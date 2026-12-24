//! Against small servers in Python, each a real process.
//!
//! No clock decides anything except where a deadline is the subject. A server
//! writes down what it receives, and a named pipe that it and all it starts
//! hold open tells when the last of them is gone.

mod eras;
mod http;
mod lists;
mod unruly;

use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::*;

/// Bounds a wait for something that has already been caused.
const PATIENCE: Duration = Duration::from_secs(30);

/// Before a server's own answers to tool calls, `reply(request)`: write down
/// every message, greet, and keep the pipe `life` open.
const SERVER: &str = r#"
import json, os, signal, subprocess, sys, threading, time
here = os.environ['HERE']
life = open(here + '/life', 'w')
os.set_inheritable(life.fileno(), True)
log = open(here + '/received', 'a', buffering=1)
def say(message):
    sys.stdout.write(json.dumps(message) + '\n')
    sys.stdout.flush()
def answer(request, result):
    say({'jsonrpc': '2.0', 'id': request['id'], 'result': result})
def text(value):
    return {'content': [{'type': 'text', 'text': value}]}
def child(stdout=subprocess.DEVNULL):
    subprocess.Popen(['/bin/sleep', '600'], stdout=stdout, close_fds=False)
def serve(reply, greet=lambda request: answer(request, {'protocolVersion': '2025-06-18',
        'capabilities': {'tools': {}}, 'serverInfo': {'name': 'fake', 'version': '1'}})):
    for line in sys.stdin:
        log.write(line)
        message = json.loads(line)
        method = message.get('method')
        if method == 'initialize': greet(message)
        elif method == 'tools/call': reply(message)
"#;

struct Fixture {
    directory: tempfile::TempDir,
    /// Where reading finds an end once nothing of the server is left
    life: std::fs::File,
}

impl Fixture {
    fn new() -> Self {
        use std::os::unix::fs::OpenOptionsExt;
        let directory = tempfile::tempdir().unwrap();
        let life = directory.path().join("life");
        let made = Command::new("mkfifo").arg(&life).status().unwrap();
        assert!(made.success());
        let mut open = std::fs::OpenOptions::new();
        let life = open.read(true).custom_flags(libc::O_NONBLOCK).open(life);
        Self {
            directory,
            life: life.unwrap(),
        }
    }

    fn path(&self) -> &Path {
        self.directory.path()
    }

    fn command(&self, script: &str) -> Command {
        let mut command = Command::new("/usr/bin/python3");
        command.args(["-c", &format!("{SERVER}{script}")]);
        command
    }

    /// To be started without a connection
    fn command_here(&self, script: &str) -> Command {
        let mut command = self.command(script);
        command.env("HERE", self.path());
        command
    }

    fn open(&self, script: &str, limits: Limits) -> Result<Connection, CallFailure> {
        self.open_until(script, limits, &CancellationToken::new())
    }

    fn open_until(
        &self,
        script: &str,
        limits: Limits,
        cancel: &CancellationToken,
    ) -> Result<Connection, CallFailure> {
        let environment = [("HERE", self.path())];
        Connection::open(
            self.command(script),
            environment,
            Era::Greeting,
            limits,
            cancel,
        )
    }

    fn received(&self) -> Vec<Value> {
        std::fs::read_to_string(self.path().join("received"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn methods(&self) -> Vec<String> {
        let received = self.received();
        let method = |message: &Value| message["method"].as_str().unwrap_or("reply").to_owned();
        received.iter().map(method).collect()
    }

    fn calls(&self) -> usize {
        self.methods()
            .iter()
            .filter(|method| *method == "tools/call")
            .count()
    }

    /// One that was ended before it opened the pipe left nothing either.
    #[track_caller]
    fn nothing_is_left(&self) {
        until(|| matches!((&self.life).read(&mut [0]), Ok(0)));
    }
}

/// An empty environment
const NOTHING: [(&str, &str); 0] = [];

fn limits() -> Limits {
    Limits {
        answer_bytes: 1024 * 1024,
        answer_values: 1_000,
        request_bytes: 64 * 1024,
        start: PATIENCE,
        call: PATIENCE,
        leave: PATIENCE,
        wind_down: PATIENCE,
    }
}

/// Where a server has to be made to leave
fn impatient() -> Limits {
    Limits {
        leave: Duration::from_millis(100),
        wind_down: Duration::from_millis(100),
        ..limits()
    }
}

fn arguments(value: Value) -> JsonObject {
    value.as_object().unwrap().clone()
}

fn call(connection: &mut Connection, value: Value) -> Result<Value, CallFailure> {
    connection.call("echo", arguments(value), &CancellationToken::new())
}

#[test]
fn a_call_arrives_once_and_as_given() {
    let fixture = Fixture::new();
    let echo = "serve(lambda r: answer(r, {'content': [], 'structuredContent':
        {'arguments': r['params']['arguments'], 'environment': dict(os.environ)}}))";
    let mut command = fixture.command(echo);
    command.env("CARRIED", "by the command");
    let environment = [("HERE", fixture.path())];
    let cancel = CancellationToken::new();
    let mut connection =
        Connection::open(command, environment, Era::Greeting, limits(), &cancel).unwrap();
    let given = json!({"text": "first\nsecond", "path": "$HOME; `id`", "n": 1.5, "none": null});
    let result = call(&mut connection, given.clone()).unwrap();
    assert_eq!(result["structuredContent"]["arguments"], given);

    let environment = &result["structuredContent"]["environment"];
    assert!(environment["HERE"].is_string());
    for name in ["HOME", "PATH", "CARRIED"] {
        assert!(environment[name].is_null(), "{name} was not given");
    }

    let received = fixture.received();
    let methods = ["initialize", "notifications/initialized", "tools/call"];
    assert_eq!(fixture.methods(), methods);
    assert_eq!(received[0]["params"]["protocolVersion"], "2025-06-18");
    assert_eq!(received[0]["params"]["capabilities"], json!({}));
    let call = json!({"name": "echo", "arguments": given});
    assert_eq!(received[2]["params"], call, "and nothing the SDK adds");
    drop(connection);
    fixture.nothing_is_left();
}

#[test]
fn a_refusal_of_one_call_leaves_the_connection_in_use() {
    let fixture = Fixture::new();
    let script = "
def reply(r):
    kind = r['params']['arguments']['kind']
    if kind == 'error': say({'jsonrpc': '2.0', 'id': r['id'], 'error': {'code': -32602, 'message': 'no such tool'}})
    elif kind == 'more': answer(r, {'resultType': 'input_required', 'requestState': 's', 'inputRequests': {}})
    elif kind == 'tool': answer(r, {'isError': True, **text('disk full')})
    else: answer(r, {})
serve(reply)";
    let mut connection = fixture.open(script, limits()).unwrap();
    let refused = call(&mut connection, json!({"kind": "error"})).unwrap_err();
    assert!(refused.message.contains("no such tool"), "{refused:?}");
    assert!(refused.may_have_run && refused.refused && !refused.interrupted);

    let more = call(&mut connection, json!({"kind": "more"})).unwrap_err();
    assert!(more.may_have_run && !more.refused, "{more:?}");
    assert_eq!(
        fixture.calls(),
        2,
        "asking for more is not a reason to send it again"
    );

    let failed = call(&mut connection, json!({"kind": "tool"})).unwrap();
    assert_eq!(failed["isError"], true);
    assert_eq!(failed["content"][0]["text"], "disk full");
    let empty = call(&mut connection, json!({"kind": "empty"})).unwrap();
    assert!(empty["content"].is_null(), "as the server gave it");
    assert_eq!(fixture.calls(), 4);
}

#[test]
fn what_is_not_a_message_or_not_for_this_call_is_passed_over() {
    let fixture = Fixture::new();
    let script = "
def reply(r):
    print('Listening on stdio', flush=True)
    say({'jsonrpc': '2.0', 'id': 4242, 'result': text('for somebody else')})
    say({'jsonrpc': '2.0', 'method': 'notifications/message', 'params': {'level': 'info', 'data': 'x'}})
    answer(r, text('mine'))
serve(reply)";
    let mut connection = fixture.open(script, limits()).unwrap();
    let result = call(&mut connection, json!({})).unwrap();
    assert_eq!(result["content"][0]["text"], "mine");
}

#[test]
fn a_request_may_be_as_long_as_the_limit_and_no_longer() {
    let fixture = Fixture::new();
    let length = "
def reply(r): answer(r, text(str(os.path.getsize(here + '/received'))))
serve(reply)";
    let mut connection = fixture.open(length, limits()).unwrap();
    let received = |connection: &mut Connection, padding: usize| {
        let before = std::fs::metadata(fixture.path().join("received")).unwrap();
        call(connection, json!({"padding": "x".repeat(padding)})).map(|result| {
            let total: u64 = result["content"][0]["text"]
                .as_str()
                .unwrap()
                .parse()
                .unwrap();
            total - before.len()
        })
    };
    // The first message after the greeting may still be on its way to the file
    received(&mut connection, 0).unwrap();
    let empty = received(&mut connection, 0).unwrap();
    let limit = limits().request_bytes;
    let room = limit - empty as usize;
    assert_eq!(
        received(&mut connection, room - 1).unwrap(),
        limit as u64 - 1
    );
    assert_eq!(received(&mut connection, room).unwrap(), limit as u64);

    let calls = fixture.calls();
    let failure = received(&mut connection, room + 1).unwrap_err();
    assert!(!failure.may_have_run, "{failure:?}");
    assert!(failure.message.contains("65536 bytes"), "{failure:?}");
    received(&mut connection, 0).expect("the connection is still in use");
    assert_eq!(fixture.calls(), calls + 1, "the long one never arrived");
}

#[test]
fn an_answer_may_be_as_long_as_the_limit_and_no_longer() {
    let script = "
def reply(r):
    def line(padding): return json.dumps({'jsonrpc': '2.0', 'id': r['id'], 'result': text('x' * padding)}) + '\\n'
    child()
    sys.stdout.write(line(r['params']['arguments']['bytes'] - len(line(0))))
    sys.stdout.flush()
serve(reply)";
    let fixture = Fixture::new();
    let mut connection = fixture.open(script, impatient()).unwrap();
    let limit = limits().answer_bytes;
    for bytes in [limit - 1, limit] {
        call(&mut connection, json!({"bytes": bytes})).unwrap();
    }
    let failure = call(&mut connection, json!({"bytes": limit + 1})).unwrap_err();
    assert!(failure.may_have_run && !failure.interrupted, "{failure:?}");
    assert!(failure.message.contains("1048576 bytes"), "{failure:?}");
    fixture.nothing_is_left();
    let after = call(&mut connection, json!({"bytes": 100})).unwrap_err();
    assert!(!after.may_have_run, "{after:?}");
    assert_eq!(fixture.calls(), 3);
}

/// Each way a server can fail to answer, with a process of its own that would
/// outlive it.
#[test]
fn without_an_answer_the_call_may_have_happened_and_nothing_is_left() {
    let soon = Limits {
        call: Duration::from_millis(300),
        ..impatient()
    };
    for (what, limits, script) in [
        ("leaves", limits(), "child(); os._exit(0)"),
        (
            "is killed",
            limits(),
            "child(); os.kill(os.getpid(), signal.SIGKILL)",
        ),
        ("is silent", soon, "child(); time.sleep(600)"),
        (
            "writes no JSON",
            soon,
            "child(); print('{oops', flush=True)",
        ),
        (
            "cannot be understood",
            limits(),
            "child(); say({'jsonrpc': '2.0', 'id': r['id'], 'error': 'boom'})",
        ),
        (
            "answers another call",
            soon,
            "child(); say({'jsonrpc': '2.0', 'id': 4242, 'result': text('no')})",
        ),
        (
            "will not leave",
            soon,
            "child(); signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(600)",
        ),
        (
            "never ends a line",
            soon,
            "child(); sys.stdout.write('x' * 3000000); sys.stdout.flush(); time.sleep(600)",
        ),
    ] {
        let fixture = Fixture::new();
        let script = format!("def reply(r):\n    {script}\nserve(reply)");
        let mut connection = fixture.open(&script, limits).unwrap();
        let failure = call(&mut connection, json!({})).unwrap_err();
        assert!(failure.may_have_run, "{what}: {failure:?}");
        assert!(!failure.interrupted, "{what}: {failure:?}");
        fixture.nothing_is_left();
        let after = call(&mut connection, json!({})).unwrap_err();
        assert!(!after.may_have_run, "{what}: {after:?}");
        assert_eq!(fixture.calls(), 1, "{what}");
    }
}

/// A helper that inherited the output keeps it open, so the end of the output
/// says nothing about the server.
#[test]
fn the_exit_of_the_server_ends_a_call_whatever_it_left_running() {
    let fixture = Fixture::new();
    let script = "
def reply(r):
    child(stdout=None)
    if r['params']['arguments']['answer']: answer(r, text('last words'))
    os._exit(0)
serve(reply)";
    let mut connection = fixture.open(script, limits()).unwrap();
    let asked = std::time::Instant::now();
    let failure = call(&mut connection, json!({"answer": false})).unwrap_err();
    assert!(failure.may_have_run && !failure.interrupted, "{failure:?}");
    assert!(failure.message.contains("exited"), "{failure:?}");
    assert!(asked.elapsed() < limits().call / 2, "not at the deadline");
    fixture.nothing_is_left();
    assert_eq!(fixture.calls(), 1);

    let fixture = Fixture::new();
    let mut connection = fixture.open(script, limits()).unwrap();
    let result = call(&mut connection, json!({"answer": true})).unwrap();
    assert_eq!(result["content"][0]["text"], "last words");
    drop(connection);
    fixture.nothing_is_left();
}

/// The server works on the call while it reads on, as one that can be cancelled
/// has to.
const CANCELLABLE: &str = "
def reply(r): open(here + '/working', 'w').close()
serve(reply)";

fn told_to_cancel(fixture: &Fixture) {
    let received = fixture.received();
    let methods = [
        "initialize",
        "notifications/initialized",
        "tools/call",
        "notifications/cancelled",
    ];
    assert_eq!(fixture.methods(), methods);
    assert_eq!(received[3]["params"]["requestId"], received[2]["id"]);
}

#[test]
fn an_interrupted_call_is_cancelled_at_the_server() {
    let fixture = Fixture::new();
    let mut connection = fixture.open(CANCELLABLE, limits()).unwrap();
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let working = fixture.path().join("working");
    let person = std::thread::spawn(move || {
        until_there(working);
        stop.cancel();
    });
    let failure = connection
        .call("work", JsonObject::new(), &cancel)
        .unwrap_err();
    person.join().unwrap();
    assert!(failure.interrupted && failure.may_have_run, "{failure:?}");
    // It had all the time it wanted to read on, and left when its input closed
    fixture.nothing_is_left();
    told_to_cancel(&fixture);

    let after = connection
        .call("work", JsonObject::new(), &cancel)
        .unwrap_err();
    assert!(after.interrupted && !after.may_have_run, "{after:?}");
}

/// It would write down that its input was closed, or that it was told to end.
#[test]
fn without_time_to_wind_down_the_server_is_killed_at_once() {
    let fixture = Fixture::new();
    let script = "
def asked(*_): open(here + '/asked', 'w').close(); os._exit(0)
signal.signal(signal.SIGTERM, asked)
def reply(r): child(); open(here + '/working', 'w').close()
serve(reply)
asked()";
    let at_once = Limits {
        wind_down: Duration::ZERO,
        ..limits()
    };
    let mut connection = fixture.open(script, at_once).unwrap();
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let working = fixture.path().join("working");
    let person = std::thread::spawn(move || {
        until_there(working);
        stop.cancel();
    });
    let failure = connection
        .call("gesture", JsonObject::new(), &cancel)
        .unwrap_err();
    person.join().unwrap();
    assert!(failure.interrupted && failure.may_have_run, "{failure:?}");
    fixture.nothing_is_left();
    assert!(!fixture.path().join("asked").exists());
}

#[test]
fn a_call_past_its_deadline_is_cancelled_at_the_server() {
    let fixture = Fixture::new();
    let soon = Limits {
        call: Duration::from_millis(300),
        ..limits()
    };
    let mut connection = fixture.open(CANCELLABLE, soon).unwrap();
    let failure = call(&mut connection, json!({})).unwrap_err();
    assert!(!failure.interrupted && failure.may_have_run, "{failure:?}");
    assert!(failure.message.contains("300ms"), "{failure:?}");
    fixture.nothing_is_left();
    told_to_cancel(&fixture);
}

/// Also while a helper holds both ends of the connection open, so that a call
/// could still be written.
#[test]
fn a_call_to_a_server_that_left_before_is_known_not_to_have_happened() {
    let leaves = "
def reply(r):
    answer(r, text('bye'))
    subprocess.Popen(['/bin/sleep', '600'], close_fds=False)
    os._exit(0)
serve(reply)";
    let closes = "
def reply(r): answer(r, text('bye')); os.close(1); time.sleep(600)
serve(reply)";
    for (script, says) in [(leaves, "has exited"), (closes, "closed the connection")] {
        let fixture = Fixture::new();
        let mut connection = fixture.open(script, impatient()).unwrap();
        call(&mut connection, json!({})).unwrap();
        let ended = |session: &mut Session| {
            session.server.has_left() || session.service.peer().is_transport_closed()
        };
        until(|| ended(connection.session.as_mut().unwrap()));
        let failure = call(&mut connection, json!({})).unwrap_err();
        assert!(!failure.may_have_run, "{failure:?}");
        assert!(failure.message.contains(says), "{failure:?}");
        assert_eq!(fixture.calls(), 1);
        fixture.nothing_is_left();
    }
}

#[test]
fn a_server_that_does_not_start_is_an_error_and_leaves_nothing() {
    let soon = Limits {
        start: Duration::from_millis(300),
        ..impatient()
    };
    let silent = "child(); serve(None, greet=lambda r: None)";
    let refuses = "child(); serve(None, greet=lambda r: say({'jsonrpc': '2.0', 'id': r['id'], \
                   'error': {'code': -32601, 'message': 'no handshake here'}}))";
    let unknown =
        "child(); serve(None, greet=lambda r: answer(r, {'protocolVersion': '1999-01-01', \
                   'capabilities': {}, 'serverInfo': {'name': 'old', 'version': '1'}}))";
    for (limits, script, says) in [
        (soon, silent, "300ms"),
        (impatient(), refuses, "no handshake here"),
        (impatient(), unknown, "1999-01-01"),
        (
            impatient(),
            "child(stdout=None); os._exit(3)",
            "exited while it started",
        ),
        (
            impatient(),
            "child(); os._exit(3)",
            "did not start as an MCP server",
        ),
    ] {
        let fixture = Fixture::new();
        let failure = fixture.open(script, limits).err().expect(script);
        assert!(failure.message.contains(says), "{failure:?}");
        assert!(!failure.may_have_run && !failure.interrupted);
        fixture.nothing_is_left();
    }
    let missing = Command::new("/nonexistent/server");
    let failure = Connection::open(
        missing,
        NOTHING,
        Era::Greeting,
        limits(),
        &CancellationToken::new(),
    );
    assert!(!failure.err().unwrap().may_have_run);
}

#[test]
fn an_interrupt_ends_the_start_too() {
    let fixture = Fixture::new();
    let cancel = CancellationToken::new();
    let script = "child(); serve(None, greet=lambda r: open(here + '/working', 'w').close())";
    let stop = cancel.clone();
    let working = fixture.path().join("working");
    let person = std::thread::spawn(move || {
        until_there(working);
        stop.cancel();
    });
    let opened = fixture.open_until(script, limits(), &cancel);
    person.join().unwrap();
    let failure = opened.err().unwrap();
    assert!(failure.interrupted && !failure.may_have_run, "{failure:?}");
    fixture.nothing_is_left();

    let never = fixture.path().join("never");
    let mut command = Command::new("touch");
    command.arg(&never);
    let failure = Connection::open(command, NOTHING, Era::Greeting, limits(), &cancel);
    let failure = failure.err().unwrap();
    assert!(failure.interrupted && !failure.may_have_run, "{failure:?}");
    assert!(!never.exists(), "nothing is started after an interrupt");
}

fn until_there(path: PathBuf) {
    until(|| path.exists());
}

#[track_caller]
fn until(mut it_is_so: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + PATIENCE;
    while !it_is_so() {
        assert!(std::time::Instant::now() < deadline, "it does not happen");
        std::thread::sleep(Duration::from_millis(5));
    }
}
