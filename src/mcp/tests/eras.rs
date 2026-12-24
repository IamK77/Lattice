//! The two protocols, and finding out which one a server speaks.

use super::super::era::find_era;
use super::*;

/// A server of the later protocol. It takes no request that does not say what
/// every request has to say.
const LATER: &str = r#"
VERSION, INFO, CAPABILITIES = ('io.modelcontextprotocol/' + key for key in
    ('protocolVersion', 'clientInfo', 'clientCapabilities'))
def refuse(request, code, **data):
    say({'jsonrpc': '2.0', 'id': request['id'], 'error': {'code': code, 'message': 'no', 'data': data}})
def discovered(request, versions=['2026-07-28']):
    answer(request, {'resultType': 'complete', 'supportedVersions': versions, 'capabilities': {'tools': {}},
        'ttlMs': 0, 'cacheScope': 'private', 'instructions': 'Be nice.',
        '_meta': {'io.modelcontextprotocol/serverInfo': {'name': 'later', 'version': '2'}}})
def later(reply, discover=discovered, greet=lambda r: refuse(r, -32601)):
    for line in sys.stdin:
        log.write(line)
        message = json.loads(line)
        if 'id' not in message: continue
        meta = message.get('params', {}).get('_meta', {})
        if message['method'] == 'initialize': greet(message)
        elif meta.get(VERSION) != '2026-07-28' or CAPABILITIES not in meta: refuse(message, -32602)
        elif message['method'] == 'server/discover': discover(message)
        else: reply(message)
def earlier(discover):
    for line in sys.stdin:
        log.write(line)
        message = json.loads(line)
        if message['method'] == 'server/discover': discover(message)
        if message['method'] == 'initialize': answer(message, {'protocolVersion': '2025-06-18',
            'capabilities': {}, 'serverInfo': {'name': 'earlier', 'version': '1'}})
"#;

impl Fixture {
    fn later(&self, script: &str, limits: Limits) -> Result<Connection, CallFailure> {
        let environment = [("HERE", self.path())];
        let command = self.command(&format!("{LATER}{script}"));
        let cancel = CancellationToken::new();
        Connection::open(command, environment, Era::Stateless, limits, &cancel)
    }

    fn era(&self, script: &str, start: Duration) -> Result<Era, CallFailure> {
        let limits = Limits {
            start,
            // On a busy machine, a server needs time to read what it was told last
            leave: Duration::from_secs(2),
            ..impatient()
        };
        let launch = || {
            let environment = vec![("HERE".to_owned(), self.path().into())];
            Endpoint::Process {
                command: self.command(&format!("{LATER}{script}")),
                environment,
            }
        };
        find_era(launch, limits, &CancellationToken::new())
    }
}

#[test]
fn a_stateless_server_is_told_everything_with_every_request() {
    let fixture = Fixture::new();
    let script = "
def reply(r):
    say({'jsonrpc': '2.0', 'id': 'mine', 'method': 'ping'})
    if r['method'] == 'tools/list': answer(r, {'resultType': 'complete', 'tools': [{'name': 'x'}]})
    else: answer(r, {'resultType': 'complete', **text(r['params']['arguments']['say'])})
later(reply)";
    let mut connection = fixture.later(script, limits()).unwrap();
    let about = connection.about();
    assert_eq!(about.protocol, "2026-07-28");
    assert_eq!(about.name.as_deref(), Some("later 2"));
    assert_eq!(about.instructions.as_deref(), Some("Be nice."));
    let tools = connection.list_tools(&CancellationToken::new()).unwrap();
    assert_eq!(tools, [ListedTool(json!({"name": "x"}))]);
    let result = call(&mut connection, json!({"say": "hello"})).unwrap();
    assert_eq!(result["content"][0]["text"], "hello");
    drop(connection);
    fixture.nothing_is_left();

    // No greeting, and no answer to a question that this protocol does not have
    let methods = ["server/discover", "tools/list", "tools/call"];
    assert_eq!(fixture.methods(), methods);
    for request in fixture.received() {
        let meta = &request["params"]["_meta"];
        let of = |key: &str| &meta[format!("io.modelcontextprotocol/{key}")];
        assert_eq!(of("protocolVersion"), "2026-07-28");
        assert_eq!(of("clientInfo")["name"], "Lattice");
        assert_eq!(of("clientCapabilities"), &json!({}));
        assert!(meta.get("progressToken").is_none());
    }
}

#[test]
fn a_stateless_call_that_is_given_up_is_cancelled() {
    let fixture = Fixture::new();
    let soon = Limits {
        call: Duration::from_millis(300),
        ..limits()
    };
    let mut connection = fixture.later("later(lambda r: None)", soon).unwrap();
    let failure = call(&mut connection, json!({})).unwrap_err();
    assert!(
        failure.may_have_run && failure.connection_ended,
        "{failure:?}"
    );
    fixture.nothing_is_left();
    let received = fixture.received();
    let methods = ["server/discover", "tools/call", "notifications/cancelled"];
    assert_eq!(fixture.methods(), methods);
    assert_eq!(received[2]["params"]["requestId"], received[1]["id"]);
}

/// What is not a complete result is an error, and no reason to send anything
/// again.
#[test]
fn a_result_of_another_kind_is_an_error() {
    let script = "
def reply(r):
    kind = r['params']['arguments']['kind']
    answer(r, {'resultType': kind, 'inputRequests': {}, 'requestState': 's', **text('x')})
";
    for start in ["later(reply)", "serve(reply)"] {
        let fixture = Fixture::new();
        let script = format!("{script}{start}");
        let mut connection = match start {
            "later(reply)" => fixture.later(&script, limits()).unwrap(),
            _ => fixture.open(&format!("{LATER}{script}"), limits()).unwrap(),
        };
        for (kind, says) in [
            (json!("input_required"), "wants to ask"),
            (json!("task"), "not known here"),
            (json!(7), "not known here"),
        ] {
            let failure = call(&mut connection, json!({"kind": kind})).unwrap_err();
            assert!(failure.message.contains(says), "{failure:?}");
            assert!(failure.may_have_run && !failure.connection_ended);
        }
        let complete = call(&mut connection, json!({"kind": "complete"})).unwrap();
        assert_eq!(complete["content"][0]["text"], "x");
        assert_eq!(fixture.calls(), 4);
    }
}

/// Long enough for a server to start on a busy machine
const START: Duration = Duration::from_secs(4);

#[test]
fn an_answer_settles_the_era() {
    for (era, script) in [
        (Era::Stateless, "later(None)"),
        (Era::Stateless, "later(None, greet=lambda r: answer(r, {}))"),
        (Era::Greeting, "earlier(lambda r: refuse(r, -32601))"),
        (Era::Greeting, "earlier(lambda r: refuse(r, -32602))"),
        (Era::Greeting, "earlier(lambda r: refuse(r, -32019))"),
        (Era::Greeting, "earlier(lambda r: refuse(r, -32042))"),
        (Era::Greeting, "earlier(lambda r: refuse(r, -32100))"),
        (Era::Greeting, "earlier(lambda r: refuse(r, 1))"),
        (Era::Greeting, "earlier(lambda r: answer(r, {}))"),
        (Era::Greeting, "earlier(lambda r: os._exit(1))"),
    ] {
        let fixture = Fixture::new();
        assert_eq!(fixture.era(script, PATIENCE).unwrap(), era, "{script}");
        fixture.nothing_is_left();
        let expected: &[&str] = match era {
            Era::Stateless => &["server/discover"],
            // By a server that was started again
            Era::Greeting => &["server/discover", "initialize", "notifications/initialized"],
        };
        assert_eq!(fixture.methods(), expected, "{script}");
    }
}

/// It speaks the later protocol, so the greeting would be wrong.
#[test]
fn a_later_server_without_a_common_version_is_never_greeted() {
    for discover in [
        "lambda r: refuse(r, -32022, supported=['2027-01-01'], requested='2026-07-28')",
        "lambda r: refuse(r, -32022)",
        "lambda r: refuse(r, -32021)",
        "lambda r: refuse(r, -32020)",
        "lambda r: refuse(r, -32099)",
        "lambda r: discovered(r, ['2027-01-01'])",
    ] {
        let fixture = Fixture::new();
        let script = format!("later(None, {discover}, greet=lambda r: answer(r, {{}}))");
        let failure = fixture.era(&script, PATIENCE).unwrap_err();
        assert!(!failure.interrupted, "{failure:?}");
        fixture.nothing_is_left();
        assert_eq!(fixture.methods(), ["server/discover"], "{discover}");
    }
}

/// The first start is the one that loads the package, and nothing is heard of
/// the server in all that time.
#[test]
fn a_slow_first_start_does_not_make_a_server_an_earlier_one() {
    let first = "
mark = here + '/loaded'
if not os.path.exists(mark): open(mark, 'w').close(); time.sleep(600)
";
    for greet in [
        // It has no greeting, or it has both protocols
        "lambda r: refuse(r, -32601)",
        "lambda r: answer(r, {'protocolVersion': '2025-06-18', 'capabilities': {}, \
         'serverInfo': {'name': 'both', 'version': '1'}})",
    ] {
        let fixture = Fixture::new();
        let script = format!("{first}later(None, greet={greet})");
        assert_eq!(fixture.era(&script, START).unwrap(), Era::Stateless);
        fixture.nothing_is_left();
        // It was greeted, and then asked once more
        let methods = fixture.methods();
        assert_eq!(methods.first().unwrap(), "initialize");
        assert_eq!(methods.last().unwrap(), "server/discover");
    }
}

#[test]
fn silence_makes_an_earlier_server_only_after_it_was_seen_to_start() {
    let fixture = Fixture::new();
    let era = fixture.era("earlier(lambda r: None)", START).unwrap();
    assert_eq!(era, Era::Greeting);
    fixture.nothing_is_left();
    let methods = [
        "server/discover",
        "initialize",
        "notifications/initialized",
        "server/discover",
    ];
    assert_eq!(fixture.methods(), methods);

    let mute = Fixture::new();
    let soon = Duration::from_millis(300);
    let failure = mute.era("time.sleep(600)", soon).unwrap_err();
    assert!(failure.message.contains("300ms"), "{failure:?}");
    mute.nothing_is_left();
}

#[test]
fn an_interrupt_ends_the_search() {
    let fixture = Fixture::new();
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let working = fixture.path().join("working");
    let person = std::thread::spawn(move || {
        until_there(working);
        stop.cancel();
    });
    let launch = || {
        let script = format!("{LATER}earlier(lambda r: open(here + '/working', 'w').close())");
        let environment = vec![("HERE".to_owned(), fixture.path().into())];
        Endpoint::Process {
            command: fixture.command(&script),
            environment,
        }
    };
    let failure = find_era(launch, limits(), &cancel).unwrap_err();
    person.join().unwrap();
    assert!(failure.interrupted, "{failure:?}");
    fixture.nothing_is_left();
    assert_eq!(fixture.methods(), ["server/discover"]);
}
