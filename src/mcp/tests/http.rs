//! Servers over HTTP. Each is played here by a thread that answers with
//! whatever a test wants, byte by byte, and keeps what it was asked.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Mutex;

use super::super::era::find_era;
use super::super::http::Address;
use super::*;

#[derive(Clone, Debug)]
struct Request {
    verb: String,
    headers: BTreeMap<String, String>,
    body: Value,
}

impl Request {
    fn method(&self) -> &str {
        self.body["method"].as_str().unwrap_or(&self.verb)
    }

    fn read(stream: &TcpStream) -> Option<Self> {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).ok().filter(|read| *read > 0)?;
        let verb = line.split(' ').next()?.to_owned();
        let mut headers = BTreeMap::new();
        loop {
            line.clear();
            reader.read_line(&mut line).ok()?;
            let Some((name, value)) = line.trim_end().split_once(": ") else {
                break;
            };
            headers.insert(name.to_ascii_lowercase(), value.to_owned());
        }
        let length = headers
            .get("content-length")
            .map_or(0, |n| n.parse().unwrap());
        let mut body = vec![0; length];
        reader.read_exact(&mut body).ok()?;
        let body = serde_json::from_slice(&body).unwrap_or_default();
        Some(Self {
            verb,
            headers,
            body,
        })
    }
}

/// The way back to the client.
trait Stream: Read + Write {}
impl Stream for TcpStream {}
impl Stream for std::io::Cursor<Vec<u8>> {}

struct Server {
    port: u16,
    asked: Arc<Mutex<Vec<Request>>>,
}

impl Server {
    /// Every request has a connection of its own.
    fn new(answer: impl Fn(&Request, &mut dyn Stream) + Send + Sync + 'static) -> Self {
        Self::for_requests(usize::MAX, answer)
    }

    /// Nobody listens there after this many.
    fn for_requests(
        most: usize,
        answer: impl Fn(&Request, &mut dyn Stream) + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (seen, answer) = (Arc::clone(&asked), Arc::new(answer));
        std::thread::spawn(move || {
            for stream in listener.incoming().take(most) {
                let (seen, answer) = (Arc::clone(&seen), Arc::clone(&answer));
                std::thread::spawn(move || {
                    let mut stream = stream.unwrap();
                    let Some(request) = Request::read(&stream) else {
                        return;
                    };
                    seen.lock().unwrap().push(request.clone());
                    answer(&request, &mut stream);
                });
            }
        });
        Self { port, asked }
    }

    fn at(&self) -> Endpoint {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("authorization", "Bearer hunter22".parse().unwrap());
        Endpoint::Remote(Address {
            url: format!("http://127.0.0.1:{}/mcp", self.port)
                .parse()
                .unwrap(),
            headers,
            token: true,
        })
    }

    fn connect(&self, era: Era, limits: Limits) -> Result<Connection, CallFailure> {
        Connection::to(self.at(), era, limits, &CancellationToken::new())
    }

    fn asked(&self) -> Vec<Request> {
        self.asked.lock().unwrap().clone()
    }

    fn methods(&self) -> Vec<String> {
        let asked = self.asked();
        asked
            .iter()
            .map(|request| request.method().to_owned())
            .collect()
    }

    fn calls(&self) -> usize {
        let methods = self.methods();
        methods
            .iter()
            .filter(|method| *method == "tools/call")
            .count()
    }
}

fn send(stream: &mut dyn Stream, status: &str, headers: &str, body: &str) {
    let length = body.len();
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\n{headers}content-length: {length}\r\nconnection: close\r\n\r\n{body}"
    );
}

const JSON: &str = "content-type: application/json; charset=utf-8\r\n";
const EVENTS: &str = "content-type: text/event-stream\r\n";

fn result(request: &Request, result: Value) -> String {
    json!({"jsonrpc": "2.0", "id": request.body["id"], "result": result}).to_string()
}

fn error(request: &Request, code: i32, message: &str) -> String {
    let error = json!({"code": code, "message": message});
    json!({"jsonrpc": "2.0", "id": request.body["id"], "error": error}).to_string()
}

fn text(text: &str) -> Value {
    json!({"content": [{"type": "text", "text": text}]})
}

/// Answers all but calls, which are for the test.
fn later(call: impl Fn(&Request, &mut dyn Stream) + Send + Sync + 'static) -> Server {
    Server::new(later_one(call))
}

fn later_one(
    call: impl Fn(&Request, &mut dyn Stream) + Send + Sync + 'static,
) -> impl Fn(&Request, &mut dyn Stream) + Send + Sync + 'static {
    move |request, stream| {
        let answer = match request.method() {
            "server/discover" => {
                json!({"resultType": "complete", "supportedVersions": ["2026-07-28"],
                "capabilities": {"tools": {}}, "ttlMs": 0, "cacheScope": "private",
                "_meta": {"io.modelcontextprotocol/serverInfo": {"name": "far", "version": "2"}}})
            }
            "tools/list" => {
                let region = json!({"type": "string", "x-mcp-header": "Region"});
                let schema = json!({"type": "object", "properties": {"region": region}});
                json!({"resultType": "complete",
                    "tools": [{"name": "echo", "inputSchema": schema}, {"name": "ü"}]})
            }
            _ => return call(request, stream),
        };
        send(stream, "200 OK", JSON, &result(request, answer));
    }
}

fn earlier(call: impl Fn(&Request, &mut dyn Stream) + Send + Sync + 'static) -> Server {
    Server::new(move |request, stream| {
        let session = request.headers.get("mcp-session-id").map(String::as_str);
        match request.method() {
            "initialize" => {
                let greeting = json!({"protocolVersion": "2025-03-26", "capabilities": {},
                    "serverInfo": {"name": "old", "version": "1"}});
                let headers = format!("{EVENTS}Mcp-Session-Id: s-1\r\n");
                let event = format!("event: message\ndata: {}\n\n", result(request, greeting));
                send(stream, "200 OK", &headers, &event);
            }
            _ if session != Some("s-1") => send(stream, "400 Bad Request", "", "no session"),
            "notifications/initialized" | "notifications/cancelled" | "POST" => {
                send(stream, "202 Accepted", "", "")
            }
            "DELETE" => send(stream, "200 OK", "", ""),
            "tools/list" => {
                let tools = json!({"tools": [{"name": "echo"}]});
                send(stream, "200 OK", JSON, &result(request, tools));
            }
            _ => call(request, stream),
        }
    })
}

/// With a call that gets an ordinary answer.
fn echo(request: &Request, stream: &mut dyn Stream) {
    let said = &request.body["params"]["arguments"]["say"];
    let answer = result(request, text(said.as_str().unwrap_or("nothing")));
    send(stream, "200 OK", JSON, &answer);
}

fn say(connection: &mut Connection, words: &str) -> String {
    let result = call(connection, json!({"say": words})).unwrap();
    result["content"][0]["text"].as_str().unwrap().to_owned()
}

#[test]
fn a_later_server_sees_in_the_headers_what_is_in_the_body() {
    let server = later(echo);
    let mut connection = server.connect(Era::Stateless, limits()).unwrap();
    let about = connection.about();
    assert_eq!(about.protocol, "2026-07-28");
    assert_eq!(about.name.as_deref(), Some("far 2"));
    let tools = connection.list_tools(&CancellationToken::new()).unwrap();
    assert_eq!(tools.len(), 2);
    assert_eq!(say(&mut connection, "one"), "one");
    let cancel = CancellationToken::new();
    let region = arguments(json!({"region": "Zürich"}));
    connection.call("echo", region, &cancel).unwrap();
    connection.call("ü", arguments(json!({})), &cancel).unwrap();
    drop(connection);

    let asked = server.asked();
    assert_eq!(
        server.methods(),
        [
            "server/discover",
            "tools/list",
            "tools/call",
            "tools/call",
            "tools/call"
        ],
        "no greeting, no session to end"
    );
    for request in &asked {
        let header = |name: &str| request.headers.get(name).map(String::as_str);
        assert_eq!(request.verb, "POST");
        assert_eq!(header("authorization"), Some("Bearer hunter22"));
        assert_eq!(header("content-type"), Some("application/json"));
        assert_eq!(
            header("accept"),
            Some("application/json, text/event-stream")
        );
        assert_eq!(header("mcp-protocol-version"), Some("2026-07-28"));
        assert_eq!(header("mcp-method"), Some(request.method()));
        assert_eq!(header("mcp-session-id"), None);
        let meta = &request.body["params"]["_meta"];
        assert_eq!(
            meta["io.modelcontextprotocol/protocolVersion"],
            "2026-07-28"
        );
    }
    let of = |n: usize, name: &str| asked[n].headers.get(name).map(String::as_str);
    assert_eq!(of(1, "mcp-name"), None);
    assert_eq!(of(2, "mcp-name"), Some("echo"));
    assert_eq!(of(2, "mcp-param-region"), None);
    assert_eq!(of(3, "mcp-param-region"), Some("=?base64?WsO8cmljaA==?="));
    assert_eq!(of(4, "mcp-name"), Some("=?base64?w7w=?="));
}

#[test]
fn an_older_server_gets_a_greeting_and_its_session_ends() {
    let server = earlier(|request, stream| {
        let answer = result(request, text("done"));
        send(stream, "200 OK", EVENTS, &format!("data: {answer}\n\n"));
    });
    let mut connection = server.connect(Era::Greeting, limits()).unwrap();
    assert_eq!(connection.about().protocol, "2025-03-26");
    connection.list_tools(&CancellationToken::new()).unwrap();
    assert_eq!(say(&mut connection, "x"), "done");
    drop(connection);

    let expected = [
        "initialize",
        "notifications/initialized",
        "tools/list",
        "tools/call",
        "DELETE",
    ];
    assert_eq!(server.methods(), expected);
    let asked = server.asked();

    for (n, request) in asked.iter().enumerate() {
        assert_eq!(request.headers["authorization"], "Bearer hunter22");
        let session = request.headers.get("mcp-session-id").map(String::as_str);
        assert_eq!(session, (n > 0).then_some("s-1"), "{request:?}");
        if n > 0 {
            assert_eq!(request.headers["mcp-protocol-version"], "2025-03-26");
        }
        assert!(!request.headers.contains_key("mcp-method"));
    }
}

/// The stream as others write it: comments, names, other line ends, events for
/// somebody else, and data in several lines.
#[test]
fn an_answer_is_found_in_a_stream() {
    let server = later(|request, stream| {
        let note = json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {}});
        let answer = result(request, text("found"));
        let (one, two) = answer.split_at(answer.find(',').unwrap() + 1);
        let events = format!(
            ": hello\r\n\r\nid: 1\ndata:\n\nretry: 5\n\nevent: message\r\ndata: {note}\r\n\r\n\
             data: no JSON\n\ndata:{one}\ndata: {two}\nid: 7\n\n"
        );
        // And it stays open
        let _ = write!(stream, "HTTP/1.1 200 OK\r\n{EVENTS}\r\n{events}");
        std::thread::sleep(PATIENCE);
    });
    let mut connection = server.connect(Era::Stateless, limits()).unwrap();
    assert_eq!(say(&mut connection, "x"), "found");
    // One that ends without an empty line, too
    let server = later(|request, stream| {
        let answer = result(request, text("last"));
        send(stream, "200 OK", EVENTS, &format!("data: {answer}"));
    });
    let mut connection = server.connect(Era::Stateless, limits()).unwrap();
    assert_eq!(say(&mut connection, "x"), "last");
}

#[test]
fn the_protocol_is_found_out() {
    let find = |server: &Server| {
        let limits = Limits {
            start: Duration::from_secs(5),
            ..limits()
        };
        find_era(|| server.at(), limits, &CancellationToken::new())
    };
    let server = later(echo);
    assert_eq!(find(&server).unwrap(), Era::Stateless);
    assert_eq!(server.methods(), ["server/discover"]);

    let server = earlier(echo);
    assert_eq!(find(&server).unwrap(), Era::Greeting);
    let greeting = [
        "server/discover",
        "initialize",
        "notifications/initialized",
        "DELETE",
    ];
    assert_eq!(server.methods(), greeting);

    // Other ways of an older server to say that it does not understand
    for refusal in [
        "404 Not Found",
        "405 Method Not Allowed",
        "406 Not Acceptable",
        "500 Internal Server Error",
        "501 Not Implemented",
        "200 OK",
        "a stream",
        "earlier versions",
    ] {
        let server = Server::new(move |request, stream| match request.method() {
            "server/discover" if refusal == "200 OK" => send(
                stream,
                refusal,
                JSON,
                &error(request, -32601, "no such method"),
            ),
            "server/discover" if refusal == "a stream" => {
                send(stream, "200 OK", EVENTS, ": nothing to say\n\n")
            }
            "server/discover" if refusal == "earlier versions" => {
                let data = json!({"supported": ["2025-06-18", "2025-11-25"], "requested": "x"});
                let refusal = json!({"code": -32022, "message": "unsupported", "data": data});
                let refusal = json!({"jsonrpc": "2.0", "id": request.body["id"], "error": refusal});
                send(stream, "400 Bad Request", JSON, &refusal.to_string())
            }
            "server/discover" => send(stream, refusal, "", ""),
            _ => {
                let greeting = json!({"protocolVersion": "2025-06-18", "capabilities": {},
                    "serverInfo": {"name": "old", "version": "1"}});
                send(stream, "200 OK", JSON, &result(request, greeting));
            }
        });
        assert_eq!(find(&server).unwrap(), Era::Greeting, "{refusal}");
    }

    // A later one with a problem of its own is not greeted
    for with_number in [true, false] {
        let server = Server::new(move |request, stream| {
            let data = json!({"supported": ["2027-01-01"], "requested": "2026-07-28"});
            let refusal = json!({"code": -32022, "message": "unsupported", "data": data});
            let mut refusal = json!({"jsonrpc": "2.0", "error": refusal});
            if with_number {
                refusal["id"] = request.body["id"].clone();
            }
            send(stream, "400 Bad Request", JSON, &refusal.to_string());
        });
        find(&server).unwrap_err();
        let methods = server.methods();
        assert!(
            !methods.contains(&"initialize".into()),
            "{with_number} {methods:?}"
        );
    }
}

/// A later server that is overloaded for a moment refuses the greeting for a
/// reason that nobody can do anything about.
#[test]
fn the_reason_of_a_later_server_is_the_first_one() {
    let server = Server::new(|request, stream| match request.method() {
        "server/discover" => send(stream, "503 Service Unavailable", "", "Come back later."),
        _ => {
            let refusal = error(request, -32020, "Missing required header: Mcp-Method");
            send(stream, "400 Bad Request", JSON, &refusal);
        }
    });
    let failure = find_era(|| server.at(), limits(), &CancellationToken::new()).unwrap_err();
    assert!(failure.message.contains("Come back later"), "{failure:?}");
}

/// Nothing is tried again that would only send the token once more.
#[test]
fn a_server_that_lets_nobody_in_is_asked_once_and_says_why() {
    for (status, headers, says) in [
        (
            "401 Unauthorized",
            "WWW-Authenticate: Bearer resource_metadata=\"x\"\r\n",
            "does not accept",
        ),
        ("403 Forbidden", "", "does not accept"),
        (
            "302 Found",
            "Location: https://elsewhere.example/x\r\n",
            "https://elsewhere.example/x, where",
        ),
        (
            "307 Temporary Redirect",
            "Location: /other\r\n",
            "sends Lattice on",
        ),
        ("429 Too Many Requests", "", "429"),
        ("303 See Other", "Location: /b/c?key=x#y\r\n", "/b/c, where"),
    ] {
        let server = Server::new(move |_, stream| send(stream, status, headers, "Sorry."));
        let failure = find_era(|| server.at(), limits(), &CancellationToken::new()).unwrap_err();
        assert!(failure.message.contains(says), "{failure:?}");
        assert!(!failure.may_have_run, "no call was made: {status}");
        assert_eq!(server.asked().len(), 1, "{status}");
    }
    // What it says in the words of the protocol does not hide that
    let server = Server::new(|request, stream| {
        let refusal = error(request, -32001, "Unauthorized");
        send(stream, "401 Unauthorized", JSON, &refusal);
    });
    let failure = find_era(|| server.at(), limits(), &CancellationToken::new()).unwrap_err();
    assert!(failure.message.contains("does not accept"), "{failure:?}");
    assert_eq!(server.asked().len(), 1);
    // Without a token it is one that wants a sign-in, whatever else is sent
    let server = Server::new(|_, stream| send(stream, "401 Unauthorized", "", ""));
    for (token, says) in [(false, "cannot sign in"), (true, "does not accept")] {
        let at = || match server.at() {
            Endpoint::Remote(address) => Endpoint::Remote(Address { token, ..address }),
            other => other,
        };
        let failure = find_era(at, limits(), &CancellationToken::new()).unwrap_err();
        assert!(failure.message.contains(says), "{failure:?}");
    }
}

#[test]
fn a_redirect_gets_nothing() {
    let other = later(echo);
    let place = format!("Location: http://127.0.0.1:{}/mcp\r\n", other.port);
    let server = later(move |_, stream| send(stream, "308 Permanent Redirect", &place, ""));
    let mut connection = server.connect(Era::Stateless, limits()).unwrap();
    let failure = call(&mut connection, json!({})).unwrap_err();
    assert!(!failure.may_have_run, "{failure:?}");
    assert!(other.asked().is_empty());
}

/// What is said about whether a call ran, for every way to go wrong. It is
/// never sent again.
#[test]
fn a_call_that_gets_no_answer_says_whether_it_may_have_run() {
    type Answer = fn(&Request, &mut dyn Stream);
    let cases: [(&str, bool, bool, Answer); 16] = [
        ("401", false, true, |_, s| {
            send(s, "401 Unauthorized", "", "")
        }),
        ("404", false, true, |_, s| send(s, "404 Not Found", "", "")),
        ("too many", false, true, |_, s| {
            send(s, "429 Too Many Requests", "", "")
        }),
        ("headers", false, true, |r, s| {
            send(
                s,
                "400 Bad Request",
                JSON,
                &error(r, -32020, "Header mismatch"),
            )
        }),
        ("headers without a number", false, true, |_, s| {
            let error = json!({"jsonrpc": "2.0", "error": {"code": -32020, "message": "x"}});
            send(s, "400 Bad Request", JSON, &error.to_string())
        }),
        ("400", true, true, |_, s| {
            send(s, "400 Bad Request", "", "what?")
        }),
        ("500", true, true, |_, s| {
            send(s, "500 Internal Server Error", "", "oops")
        }),
        ("closed", true, true, |_, _| ()),
        ("307", false, true, |_, s| {
            send(s, "307 Temporary Redirect", "Location: /b\r\n", "")
        }),
        ("303", true, true, |_, s| {
            send(s, "303 See Other", "Location: /b\r\n", "")
        }),
        ("half an answer", true, true, |_, s| {
            let _ = write!(s, "HTTP/1.1 200 OK\r\n{JSON}content-length: 50\r\n\r\n{{");
        }),
        ("no JSON", true, true, |_, s| {
            send(s, "200 OK", JSON, "<html>")
        }),
        ("a page", true, true, |_, s| {
            send(s, "200 OK", "content-type: text/html\r\n", "Hi")
        }),
        ("nothing", true, true, |_, s| {
            send(s, "202 Accepted", "", "")
        }),
        ("a stream without it", true, true, |_, s| {
            send(s, "200 OK", EVENTS, "data: {}\n\n: bye\n\n")
        }),
        ("an error of the protocol", true, false, |r, s| {
            send(
                s,
                "400 Bad Request",
                JSON,
                &error(r, -32602, "no such column"),
            )
        }),
    ];
    for (what, may_have_run, connection_ended, answer) in cases {
        let server = later(answer);
        let mut connection = server.connect(Era::Stateless, limits()).unwrap();
        let failure = call(&mut connection, json!({})).unwrap_err();
        assert_eq!(failure.may_have_run, may_have_run, "{what}: {failure:?}");
        assert_eq!(
            failure.connection_ended, connection_ended,
            "{what}: {failure:?}"
        );
        assert_eq!(failure.refused, !connection_ended, "{what}: {failure:?}");
        let named = format!("{failure:?}").contains("127.0.0.1");
        assert_eq!(named, what.starts_with("30"), "{what}: {failure:?}");
        assert_eq!(server.calls(), 1, "{what}");
    }
    // The server is gone when the call comes
    let server = Server::for_requests(1, later_one(echo));
    let mut connection = server.connect(Era::Stateless, limits()).unwrap();
    let failure = call(&mut connection, json!({})).unwrap_err();
    assert!(
        !failure.may_have_run && failure.connection_ended,
        "{failure:?}"
    );
    assert!(failure.message.contains("cannot be reached"), "{failure:?}");
}

/// The numbers of the later protocol mean nothing in an answer of an older
/// server, and least of all that a call did not run.
#[test]
fn an_older_server_s_own_number_is_not_one_of_the_protocol() {
    for code in [-32020, -32050] {
        let server = earlier(move |_, stream| {
            let error =
                json!({"jsonrpc": "2.0", "id": null, "error": {"code": code, "message": "x"}});
            send(
                stream,
                "500 Internal Server Error",
                JSON,
                &error.to_string(),
            );
        });
        let mut connection = server.connect(Era::Greeting, limits()).unwrap();
        let failure = call(&mut connection, json!({})).unwrap_err();
        assert!(
            failure.may_have_run && !failure.refused,
            "{code}: {failure:?}"
        );
    }
}

/// The key can be anywhere in what the server says, and can only be found
/// there while it is whole.
#[test]
fn what_a_server_says_with_an_error_is_not_cut_before_a_key_is_looked_for() {
    // Around any length at which something could be cut
    for before in (240..310).chain(1_990..2_050) {
        let page = format!("{}hunter22 and more", "x".repeat(before));
        let server = later(move |_, stream| send(stream, "502 Bad Gateway", "", &page));
        let mut connection = server.connect(Era::Stateless, limits()).unwrap();
        let failure = call(&mut connection, json!({})).unwrap_err();
        let said = failure.said(&Secrets::new(vec!["hunter22".into()]));
        assert!(
            said.contains("502") && !said.contains("hunt"),
            "{before}: {said}"
        );
        assert!(said.chars().count() <= MAX_MESSAGE_CHARS);
    }
}

/// Such as looking up a name, which has no end of its own.
#[test]
fn work_that_cannot_be_called_off_does_not_hold_up_the_end() {
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    runtime.spawn_blocking(|| std::thread::sleep(Duration::from_secs(30)));
    let _inside = runtime.enter();
    let address = match later(echo).at() {
        Endpoint::Remote(address) => address,
        Endpoint::Process { .. } => unreachable!(),
    };
    // Its transport stays, so the task does not end by itself
    let (_transport, remote, _) = HttpTransport::new(address, Era::Stateless, &limits()).unwrap();
    drop(_inside);
    let since = std::time::Instant::now();
    Far::Remote(remote).end(runtime, Duration::from_millis(100));
    assert!(
        since.elapsed() < Duration::from_secs(10),
        "{:?}",
        since.elapsed()
    );
}

/// A server that does one thing at a time reads the reply to its question only
/// after it has sent all of its answer.
#[test]
fn a_question_does_not_hold_up_the_reading_and_not_all_are_answered() {
    let server = earlier(|request, stream| {
        let ping = |n: usize| json!({"jsonrpc": "2.0", "id": n, "method": "ping"});
        let pings: String = (0..40).map(|n| format!("data: {}\n\n", ping(n))).collect();
        let answer = result(request, text(&"x".repeat(900_000)));
        send(
            stream,
            "200 OK",
            EVENTS,
            &format!("{pings}data: {answer}\n\n"),
        );
    });
    let mut connection = server.connect(Era::Greeting, limits()).unwrap();
    assert_eq!(say(&mut connection, "x").len(), 900_000);
    drop(connection);
    let replies = server
        .methods()
        .iter()
        .filter(|method| *method == "POST")
        .count();
    assert!(replies <= 16, "{replies}");

    // One that wants to see the reply first
    let (replied, seen) = std::sync::mpsc::channel();
    let (replied, seen) = (Mutex::new(replied), Mutex::new(seen));
    let server = Server::new(move |request, stream| match request.method() {
        "POST" => {
            let _ = replied.lock().unwrap().send(());
            send(stream, "202 Accepted", "", "");
        }
        "tools/call" => {
            let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
            let _ = write!(stream, "HTTP/1.1 200 OK\r\n{EVENTS}\r\ndata: {ping}\n\n");
            seen.lock().unwrap().recv_timeout(PATIENCE).unwrap();
            let _ = write!(stream, "data: {}\n\n", result(request, text("after it")));
        }
        "initialize" => {
            let greeting = json!({"protocolVersion": "2025-06-18", "capabilities": {},
                "serverInfo": {"name": "old", "version": "1"}});
            send(stream, "200 OK", JSON, &result(request, greeting));
        }
        _ => send(stream, "202 Accepted", "", ""),
    });
    let mut connection = server.connect(Era::Greeting, limits()).unwrap();
    assert_eq!(say(&mut connection, "x"), "after it");
    let asked = server.asked();
    let reply = asked
        .iter()
        .find(|request| request.method() == "POST")
        .unwrap();
    assert_eq!(reply.body, json!({"jsonrpc": "2.0", "id": 1, "result": {}}));
}

/// One that was kept could be closed at the other end just as a call goes out.
#[test]
fn every_request_has_a_connection_of_its_own() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let most = Arc::new(Mutex::new(0));
    let counted = Arc::clone(&most);
    std::thread::spawn(move || {
        let answer = later_one(echo);
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            stream
                .set_read_timeout(Some(Duration::from_millis(200)))
                .unwrap();
            let mut requests = 0;
            while let Some(request) = Request::read(&stream) {
                requests += 1;
                let mut most = counted.lock().unwrap();
                *most = requests.max(*most);
                // As a server that would keep it
                let mut body = std::io::Cursor::new(Vec::new());
                answer(&request, &mut body);
                let body = String::from_utf8(body.into_inner())
                    .unwrap()
                    .replace("connection: close\r\n", "");
                stream.write_all(body.as_bytes()).unwrap();
            }
        }
    });
    let at = Endpoint::Remote(Address {
        url: format!("http://127.0.0.1:{port}/").parse().unwrap(),
        headers: Default::default(),
        token: false,
    });
    let cancel = CancellationToken::new();
    let mut connection = Connection::to(at, Era::Stateless, limits(), &cancel).unwrap();
    for _ in 0..3 {
        say(&mut connection, "x");
    }
    assert_eq!(*most.lock().unwrap(), 1);
}

#[test]
fn a_session_that_the_server_ended_is_not_used_again() {
    let server = earlier(|_, stream| send(stream, "404 Not Found", "", ""));
    let mut connection = server.connect(Era::Greeting, limits()).unwrap();
    let failure = call(&mut connection, json!({})).unwrap_err();
    assert!(
        failure.message.contains("ended this session"),
        "{failure:?}"
    );
    assert!(!failure.may_have_run && failure.connection_ended);
    assert_eq!(server.calls(), 1);
}

#[test]
fn an_answer_has_a_limit_in_every_form() {
    let small = Limits {
        answer_bytes: 2_000,
        answer_values: 100,
        ..limits()
    };
    for stream in [false, true] {
        for (long, many) in [(false, false), (true, false), (false, true)] {
            let server = later(move |request, to| {
                let mut answer = text(&"x".repeat(if long { 2_000 } else { 1_000 }));
                if many {
                    answer["more"] = json!(vec![0; 100]);
                }
                let answer = result(request, answer);
                match stream {
                    true => send(to, "200 OK", EVENTS, &format!("data: {answer}\n\n")),
                    false => send(to, "200 OK", JSON, &answer),
                }
            });
            let mut connection = server.connect(Era::Stateless, small).unwrap();
            let answered = call(&mut connection, json!({}));
            assert_eq!(answered.is_ok(), !long && !many, "{stream} {answered:?}");
            if let Err(failure) = answered {
                assert!(
                    failure.may_have_run && failure.connection_ended,
                    "{failure:?}"
                );
            }
        }
    }
    // In many short lines
    let server = later(|_, stream| {
        let lines = "data: xxxxxxxx\n".repeat(100_000);
        send(stream, "200 OK", EVENTS, &lines);
    });
    let mut connection = server.connect(Era::Stateless, small).unwrap();
    let failure = call(&mut connection, json!({})).unwrap_err();
    assert!(failure.message.contains("2000 bytes"), "{failure:?}");
    // And of a request
    let little = Limits {
        request_bytes: 2_000,
        ..limits()
    };
    let server = later(echo);
    let mut connection = server.connect(Era::Stateless, little).unwrap();
    let failure = call(&mut connection, json!({"say": "x".repeat(2_000)})).unwrap_err();
    assert!(
        !failure.may_have_run && !failure.connection_ended,
        "{failure:?}"
    );
    assert_eq!(say(&mut connection, "still here"), "still here");
    assert_eq!(server.calls(), 1);
}

/// Neither a server that says nothing nor one that never stops can keep a call
/// longer than its time, or fill the memory.
#[test]
fn a_deadline_holds_and_the_request_is_closed() {
    for endless in ["", ": still there\n", "data: {}\n\n", "data: x\n"] {
        let (closed, noticed) = std::sync::mpsc::channel();
        let closed = Mutex::new(closed);
        let server = later(move |_, stream| {
            let _ = write!(stream, "HTTP/1.1 200 OK\r\n{EVENTS}\r\n");
            match endless.is_empty() {
                true => drop(stream.read(&mut [0])),
                false => while stream.write_all(endless.as_bytes()).is_ok() {},
            }
            let _ = closed.lock().unwrap().send(());
        });
        let limits = Limits {
            call: Duration::from_millis(300),
            answer_bytes: 1024 * 1024 * 1024,
            ..limits()
        };
        let mut connection = server.connect(Era::Stateless, limits).unwrap();
        let since = std::time::Instant::now();
        let failure = call(&mut connection, json!({})).unwrap_err();
        assert!(
            failure.message.contains("300ms"),
            "{endless:?}: {failure:?}"
        );
        assert!(failure.may_have_run && !failure.interrupted);
        assert!(since.elapsed() < Duration::from_secs(10), "{endless:?}");
        noticed
            .recv_timeout(PATIENCE)
            .expect("the server sees the end");
        assert_eq!(server.calls(), 1);
    }
}

#[test]
fn an_interrupt_closes_the_request_and_tells_an_older_server() {
    for era in [Era::Stateless, Era::Greeting] {
        let (at, reached) = std::sync::mpsc::channel();
        let at = Mutex::new(at);
        let wait = move |_: &Request, stream: &mut dyn Stream| {
            let _ = at.lock().unwrap().send(());
            let _ = stream.read(&mut [0]);
        };
        let server = match era {
            Era::Stateless => later(wait),
            Era::Greeting => earlier(wait),
        };
        let mut connection = server.connect(era, limits()).unwrap();
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        let stopping = std::thread::spawn(move || {
            reached.recv_timeout(PATIENCE).unwrap();
            stop.cancel();
        });
        let failure = connection
            .call("echo", arguments(json!({})), &cancel)
            .unwrap_err();
        stopping.join().unwrap();
        assert!(failure.interrupted && failure.may_have_run && failure.connection_ended);
        let told = server
            .methods()
            .contains(&"notifications/cancelled".to_owned());
        assert_eq!(told, era == Era::Greeting, "{:?}", server.methods());
        assert_eq!(server.calls(), 1);
    }
}
