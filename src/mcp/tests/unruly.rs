//! Servers that talk too much, do not listen, or do not want to leave.

use std::time::Instant;

use rmcp::model::{
    CancelledNotification, CancelledNotificationParam, JsonRpcMessage, PingRequest, RequestId,
};
use rmcp::transport::Transport as _;

use super::*;

/// Lines nobody asked for, of every kind.
const NOISE: &str = r#"
NOISE = {
    'text': 'Listening on stdio',
    'nothing': '',
    'log': '{"level":30,"id":1,"error":"x","msg":"hello"}',
    'notification': '{"jsonrpc":"2.0","method":"notifications/message","params":{"level":"info","data":"x"}}',
    'answer': '{"jsonrpc":"2.0","id":4242,"result":{"content":[]}}',
    'ping': '{"jsonrpc":"2.0","id":7,"method":"ping"}',
    'question': '{"jsonrpc":"2.0","id":7,"method":"sampling/createMessage","params":{}}',
}
def make(kind, lines):
    noise = memoryview((NOISE[kind] + '\n').encode() * lines)
    while noise: noise = noise[os.write(1, noise):]
def make_for(kind, seconds):
    end = time.monotonic() + seconds
    while time.monotonic() < end: make(kind, 1000)
"#;

const KINDS: [&str; 7] = [
    "text",
    "nothing",
    "log",
    "notification",
    "answer",
    "ping",
    "question",
];

/// The server does not read while it makes noise. So an answer to all of that
/// would have nowhere to go.
#[test]
fn noise_before_an_answer_neither_hides_it_nor_piles_up() {
    let script = format!(
        "{NOISE}
def reply(r):
    make(r['params']['arguments']['kind'], 50000)
    answer(r, text('mine'))
    make(r['params']['arguments']['kind'], 50000)
    open(here + '/quiet', 'w').close()
serve(reply)"
    );
    for kind in KINDS {
        let fixture = Fixture::new();
        let mut connection = fixture.open(&script, limits()).unwrap();
        let result = call(&mut connection, json!({"kind": kind})).unwrap();
        assert_eq!(result["content"][0]["text"], "mine", "{kind}");
        // The other half comes while nobody waits for anything
        until_there(fixture.path().join("quiet"));
        let runtime = &connection.session.as_ref().unwrap().runtime;
        let tasks = runtime.metrics().num_alive_tasks();
        assert!(tasks < 10, "{kind}: {tasks} tasks");
        call(&mut connection, json!({"kind": kind})).unwrap();
        drop(connection);
        fixture.nothing_is_left();

        let ours = [
            "initialize",
            "notifications/initialized",
            "tools/call",
            "tools/call",
        ];
        let methods = fixture.methods();
        let (replies, rest): (Vec<_>, Vec<_>) =
            methods.iter().partition(|method| *method == "reply");
        assert_eq!(rest, ours, "{kind}");
        let asked = ["ping", "question"].contains(&kind);
        assert_eq!(!replies.is_empty(), asked, "{kind}: {}", replies.len());
        assert!(replies.len() < 10_000, "{kind}: {}", replies.len());
    }
}

#[test]
fn a_question_is_answered_or_declined() {
    let fixture = Fixture::new();
    let script = "
def reply(r):
    for method in ['ping', 'roots/list', 'sampling/createMessage', 'made/up']:
        say({'jsonrpc': '2.0', 'id': method, 'method': method})
        log.write(sys.stdin.readline())
    say({'jsonrpc': '2.0', 'id': 'x' * 100000, 'method': 'ping'})
    say({'jsonrpc': '2.0', 'id': r['id'], 'method': 'ping'})
    log.write(sys.stdin.readline())
    answer(r, text('thanks'))
serve(reply)";
    let mut connection = fixture.open(script, limits()).unwrap();
    call(&mut connection, json!({})).unwrap();
    let received = fixture.received();
    let call = &received[2]["id"];
    assert_eq!(received[3]["id"], "ping");
    assert_eq!(received[3]["result"], json!({}));
    for (reply, method) in [
        (4, "roots/list"),
        (5, "sampling/createMessage"),
        (6, "made/up"),
    ] {
        assert_eq!(received[reply]["id"], method);
        assert_eq!(received[reply]["error"]["code"], -32601);
    }
    // The one before it, with a name longer than a message may be, has no reply
    assert_eq!(&received[7]["id"], call);
    assert_eq!(received.len(), 8);
}

/// A server may ask several things at once and wait for all of the replies.
#[test]
fn questions_that_come_together_are_all_answered() {
    let fixture = Fixture::new();
    let script = "
def reply(r):
    ids = list(range(100, 116))
    lines = [json.dumps({'jsonrpc': '2.0', 'id': i, 'method': 'ping'}) for i in ids]
    sys.stdout.write('\\n'.join(lines) + '\\n')
    sys.stdout.flush()
    for _ in ids:
        log.write(sys.stdin.readline())
    answer(r, text('thanks'))
serve(reply)";
    let mut connection = fixture.open(script, limits()).unwrap();
    call(&mut connection, json!({})).unwrap();
    let received = fixture.received();
    let ids: Vec<_> = received[3..].iter().map(|reply| &reply["id"]).collect();
    assert_eq!(json!(ids), json!((100..116).collect::<Vec<_>>()));
}

/// Neither a deadline nor a person waits for a server to be quiet.
#[test]
fn noise_does_not_hold_up_a_deadline_or_an_interrupt() {
    const LONG: f64 = 10.0;
    let soon = Limits {
        start: Duration::from_millis(300),
        call: Duration::from_millis(300),
        ..impatient()
    };
    for kind in ["notification", "ping", "log"] {
        let starting = format!("{NOISE}\nserve(None, greet=lambda r: make_for('{kind}', {LONG}))");
        let working = format!("{NOISE}\nserve(lambda r: make_for('{kind}', {LONG}))");
        for interrupt in [false, true] {
            let limits = if interrupt { impatient() } else { soon };
            let cancel = CancellationToken::new();
            let stop = cancel.clone();
            let person = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(500));
                if interrupt {
                    stop.cancel();
                }
            });
            let fixture = Fixture::new();
            let since = Instant::now();
            let failure = fixture.open_until(&starting, limits, &cancel).err();
            assert_eq!(failure.unwrap().interrupted, interrupt, "{kind}");
            assert!(since.elapsed().as_secs_f64() < LONG * 0.8, "{kind}");
            person.join().unwrap();
            fixture.nothing_is_left();
        }
        for interrupt in [false, true] {
            let limits = Limits {
                start: PATIENCE,
                ..if interrupt { impatient() } else { soon }
            };
            let fixture = Fixture::new();
            let mut connection = fixture.open(&working, limits).unwrap();
            let cancel = CancellationToken::new();
            let stop = cancel.clone();
            let person = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                if interrupt {
                    stop.cancel();
                }
            });
            let since = Instant::now();
            let failure = connection
                .call("x", JsonObject::new(), &cancel)
                .unwrap_err();
            assert_eq!(failure.interrupted, interrupt, "{kind}: {failure:?}");
            assert!(failure.may_have_run, "{kind}: {failure:?}");
            assert!(since.elapsed().as_secs_f64() < LONG * 0.8, "{kind}");
            person.join().unwrap();
            fixture.nothing_is_left();
        }
    }
}

/// Wherever an interrupt falls, a server never hears of a cancellation before
/// the call, and what it was not sent did not happen.
#[test]
fn a_cancellation_never_overtakes_its_call() {
    for turn in 0..24 {
        let fixture = Fixture::new();
        let mut connection = fixture.open("serve(lambda r: None)", limits()).unwrap();
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let person = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_micros(turn * 5));
            stop.cancel();
        });
        let failure = connection
            .call("x", JsonObject::new(), &cancel)
            .unwrap_err();
        person.join().unwrap();
        // One that was interrupted before it was sent leaves the server there
        drop(connection);
        fixture.nothing_is_left();
        let methods = fixture.methods();
        let expected: &[&str] = match failure.may_have_run {
            true => &["tools/call", "notifications/cancelled"],
            false => &[],
        };
        assert_eq!(methods[2..], *expected, "turn {turn}");
    }
}

/// Whichever is waited for first.
#[test]
fn messages_go_out_in_the_order_they_were_made() {
    let directory = tempfile::tempdir().unwrap();
    let written = directory.path().join("written");
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "exec cat > \"$0\""]).arg(&written);
    let (server, output, input) = ServerProcess::start(command, PATIENCE).unwrap();
    let runtime = Runtime::new().unwrap();
    runtime.block_on(async {
        let (mut transport, _state) =
            Transport::new(output, input, Era::Greeting, &limits()).unwrap();
        for id in 0..50 {
            let request = ClientRequest::PingRequest(PingRequest::default());
            let id = RequestId::Number(id);
            let first = transport.send(JsonRpcMessage::request(request, id.clone()));
            let param = CancelledNotificationParam::new(Some(id), None);
            let notice = CancelledNotification::new(param);
            let second = transport.send(JsonRpcMessage::notification(notice.into()));
            second.await.unwrap();
            first.await.unwrap();
        }
    });
    drop(runtime);
    drop(server);
    let written = std::fs::read_to_string(written).unwrap();
    let order: Vec<_> = written
        .lines()
        .map(|line| line.contains("cancelled"))
        .collect();
    assert_eq!(order, [false, true].repeat(50));
}

/// The replies to its questions fill the way to a server that does not read,
/// and must not take the place of what comes after them.
#[test]
fn questions_leave_room_for_a_cancellation() {
    let fixture = Fixture::new();
    let script = "
def reply(r):
    for i in range(100):
        say({'jsonrpc': '2.0', 'id': 'x' * 2000, 'method': 'ping'})
        time.sleep(0.002)
    open(here + '/working', 'w').close()
    while not os.path.exists(here + '/listen'): time.sleep(0.01)
serve(reply)";
    let mut connection = fixture.open(script, limits()).unwrap();
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let directory = fixture.path().to_owned();
    let person = std::thread::spawn(move || {
        until_there(directory.join("working"));
        stop.cancel();
        // The notice is made meanwhile, and there is no way to write it yet
        std::thread::sleep(Duration::from_millis(300));
        std::fs::write(directory.join("listen"), "").unwrap();
    });
    let failure = connection
        .call("x", JsonObject::new(), &cancel)
        .unwrap_err();
    person.join().unwrap();
    assert!(failure.interrupted && failure.may_have_run, "{failure:?}");
    fixture.nothing_is_left();
    let told = fixture.methods();
    assert!(told.contains(&"notifications/cancelled".into()));
}

/// A server can repeat an answer as often as it likes.
#[test]
fn an_answer_is_taken_once() {
    let fixture = Fixture::new();
    let script = "
for line in sys.stdin:
    for again in range(3): answer(json.loads(line), text('x'))";
    let (server, output, input) =
        ServerProcess::start(fixture.command_here(script), PATIENCE).unwrap();
    let runtime = Runtime::new().unwrap();
    runtime.block_on(async {
        let (mut transport, _state) =
            Transport::new(output, input, Era::Greeting, &limits()).unwrap();
        for id in 0..5 {
            let request = ClientRequest::PingRequest(PingRequest::default());
            let id = RequestId::Number(id);
            let request = JsonRpcMessage::request(request, id.clone());
            transport.send(request).await.unwrap();
            let JsonRpcMessage::Response(answer) = transport.receive().await.unwrap() else {
                panic!("not an answer");
            };
            assert_eq!(answer.id, id);
        }
    });
    drop(runtime);
    drop(server);
}

/// A call that fills the way to a server that does not read cannot be followed
/// by its cancellation. That is not waited for.
#[test]
fn a_server_that_does_not_read_does_not_hold_up_the_end_of_a_call() {
    let fixture = Fixture::new();
    let script = "
greeting = json.loads(sys.stdin.readline())
answer(greeting, {'protocolVersion': '2025-06-18', 'capabilities': {},
    'serverInfo': {'name': 'deaf', 'version': '1'}})
time.sleep(600)";
    let limits = Limits {
        request_bytes: 8 << 20,
        call: Duration::from_millis(300),
        ..impatient()
    };
    let mut connection = fixture.open(script, limits).unwrap();
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let long = json!({"text": "x".repeat(4 << 20)});
        let _ = tell.send(call(&mut connection, long));
    });
    let failure = told.recv_timeout(PATIENCE).expect("it returns");
    // It got the beginning, and nobody can say what it made of that
    assert!(failure.unwrap_err().may_have_run);
    fixture.nothing_is_left();
}

/// It takes itself out of the group that is ended.
#[test]
fn a_server_in_another_process_group_is_ended_too() {
    let script = "
tests = os.getpgid(os.getppid())
signal.signal(signal.SIGTERM, signal.SIG_IGN)
def reply(r): child(); os.setpgid(0, tests); open(here + '/working', 'w').close(); time.sleep(600)
serve(reply)";
    for wind_down in [Duration::ZERO, Duration::from_millis(100)] {
        let limits = Limits {
            wind_down,
            ..limits()
        };
        let fixture = Fixture::new();
        let mut connection = fixture.open(script, limits).unwrap();
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let working = fixture.path().join("working");
        std::thread::spawn(move || {
            until_there(working);
            stop.cancel();
        });
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tell.send(connection.call("x", JsonObject::new(), &cancel));
        });
        let failure = told.recv_timeout(PATIENCE).expect("it returns");
        let failure = failure.unwrap_err();
        assert!(!failure.message.contains("still running"), "{failure:?}");
        fixture.nothing_is_left();
    }
}

/// The end of an idle connection, one step after the other: its input closes,
/// it has time, and only then it is asked with a signal.
#[test]
fn an_idle_server_is_asked_to_leave_before_it_is_made_to() {
    let script = "
def note(what): open(here + '/' + what, 'w').close()
def asked(*_): note('asked'); os._exit(0)
signal.signal(signal.SIGTERM, asked)
serve(None)
note('closed')
time.sleep(LINGER)
note('done')";
    let polite = Fixture::new();
    let connection = polite.open(&format!("LINGER = 0.3{script}"), limits());
    drop(connection.unwrap());
    polite.nothing_is_left();
    let there = |fixture: &Fixture, what: &str| fixture.path().join(what).exists();
    assert!(there(&polite, "closed") && there(&polite, "done"));
    assert!(!there(&polite, "asked"));

    let slow = Fixture::new();
    let limits = Limits {
        leave: Duration::from_secs(2),
        ..limits()
    };
    let connection = slow.open(&format!("LINGER = 600{script}"), limits);
    drop(connection.unwrap());
    slow.nothing_is_left();
    assert!(there(&slow, "closed") && there(&slow, "asked"));
    assert!(!there(&slow, "done"));
}
