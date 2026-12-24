//! The component against a server that is played here. The connection has tests
//! of its own, and `tests/mcp_servers.rs` has the two together.
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use base64::{engine::general_purpose::STANDARD, Engine};

use super::*;
use crate::mcp::config::ConfirmedTool;
use crate::mcp::Era;
use crate::{AssemblyManifest, ComponentInstance, Factory, Kernel, KernelOptions, Wire};

/// What the played server does with one call.
type Reply = Result<Value, CallFailure>;

/// What a played server is asked, and what it answers.
#[derive(Default)]
struct Play {
    /// One for each time it is started: the tools it has then, by fingerprint
    starts: VecDeque<Result<Offered, CallFailure>>,
    replies: VecDeque<Reply>,
    /// `start`, or the name and the arguments of a call
    asked: Vec<Value>,
    /// Called off while it works on a call
    interrupt: bool,
}

struct Played(Arc<Mutex<Play>>, Offered);

impl Talk for Played {
    fn list(&mut self, _: &str, _: &CancellationToken) -> Result<Offered, CallFailure> {
        Ok(self.1.clone())
    }
    fn call(
        &mut self,
        tool: &str,
        arguments: JsonObject,
        cancel: &CancellationToken,
    ) -> Result<Value, CallFailure> {
        let mut play = self.0.lock().unwrap();
        play.asked.push(json!([tool, arguments]));
        if play.interrupt {
            cancel.cancel();
        }
        play.replies.pop_front().expect("no call beyond these")
    }
}

fn failure(message: &str, may_have_run: bool, connection_ended: bool) -> CallFailure {
    let mut failure = CallFailure::before(message);
    failure.may_have_run = may_have_run;
    failure.connection_ended = connection_ended;
    // The one way to settle a call that got there without a result
    failure.refused = may_have_run && !connection_ended;
    failure
}

fn text(text: &str) -> Reply {
    Ok(json!({"content": [{"type": "text", "text": text}]}))
}

/// As `tools` in the lock file: two that the person confirmed.
fn confirmed() -> Confirmed {
    let tool = |name: &str| ConfirmedTool {
        name: name.into(),
        offered_as: format!("mcp__db__{name}"),
        declaration: json!({"name": format!("mcp__db__{name}"), "description": "",
            "parameters": {"type": "object"}, "effects": {"executes": true}}),
        said_to_be_read_only: false,
        fingerprint: format!("{name} 1"),
    };
    Confirmed {
        era: Era::Stateless,
        tools: vec![tool("query"), tool("drop")],
    }
}

fn offered(tools: &[(&str, &str)]) -> Result<Offered, CallFailure> {
    let tools = tools.iter();
    Ok(tools.map(|(a, b)| (a.to_string(), b.to_string())).collect())
}

fn unchanged() -> Result<Offered, CallFailure> {
    offered(&[("query", "query 1"), ("drop", "drop 1")])
}

struct Stage {
    kernel: Kernel,
    play: Arc<Mutex<Play>>,
    directory: tempfile::TempDir,
    calls: usize,
}

impl Stage {
    fn new(starts: Vec<Result<Offered, CallFailure>>, replies: Vec<Reply>) -> Self {
        let play = Arc::new(Mutex::new(Play {
            starts: starts.into(),
            replies: replies.into(),
            ..Default::default()
        }));
        let directory = tempfile::tempdir().unwrap();
        let set_up = crate::mcp::config::Server {
            reach: crate::mcp::config::Launch::default().into(),
            allow: vec![],
            timeout: Duration::from_secs(5),
        };
        let files = Files(directory.path().into());
        let config = config("db", &files, &set_up, &confirmed());
        let server = manifest("db", &set_up, &confirmed());
        let driver = ComponentManifest {
            name: "driver".into(),
            outputs: vec![
                PortDecl::new("out", &[ce::TOOL_EXEC_STARTED]),
                PortDecl::new("stop", &[ce::INTERRUPTED]),
            ],
            ..Default::default()
        };
        struct Quiet;
        impl Component for Quiet {
            fn handle(&mut self, _: &str, _: &EventEnvelope, _: &mut Ctx) {}
        }
        let shared = Arc::clone(&play);
        let factories: [(String, Factory); 3] = [
            ("driver".into(), Box::new(|_| Box::new(Quiet))),
            (
                mcp::NAME.into(),
                Box::new(|c| Box::new(mcp::Mcp::from_config(c))),
            ),
            (
                name("db"),
                Box::new(move |c| {
                    let play = Arc::clone(&shared);
                    let open: Open = Box::new(move |_, _| {
                        let mut playing = play.lock().unwrap();
                        playing.asked.push(json!("start"));
                        let secrets = Secrets::new(vec!["hunter22".into()]);
                        let tools = playing.starts.pop_front().expect("no more starts");
                        let tools = tools.map_err(|failure| NoAnswer::of(&failure, &secrets))?;
                        let server = Played(Arc::clone(&play), tools);

                        Ok((Box::new(server) as Box<dyn Talk>, secrets))
                    });
                    Box::new(McpServer::connecting(c, open))
                }),
            ),
        ];
        let assembly = AssemblyManifest {
            instances: [
                ("driver".to_string(), ComponentInstance::new("driver", None)),
                ("mcp".to_string(), ComponentInstance::new(mcp::NAME, None)),
                (
                    name("db"),
                    ComponentInstance::new(&name("db"), Some(config)),
                ),
            ]
            .into(),
            wires: vec![
                Wire::new("driver.out", "mcp-db.execute"),
                Wire::new("driver.stop", "mcp-db.control"),
            ],
        };
        let registry = [driver, mcp::manifest(), server].map(|part| (part.name.clone(), part));
        let options = KernelOptions {
            log_file: Some(directory.path().join("this.ledger")),
            ..KernelOptions::default()
        };
        let mut factories: HashMap<String, Factory> = factories.into();
        let kernel = Kernel::start(&assembly, &registry.into(), &mut factories, options);
        Self {
            kernel: kernel.unwrap(),
            play,
            directory,
            calls: 0,
        }
    }

    /// Everything the component said about this call.
    fn call(&mut self, tool: &str, arguments: Value) -> Vec<EventEnvelope> {
        self.calls += 1;
        let id = format!("call-{}", self.calls);
        let request = json!({"call": id, "tool": tool, "arguments": arguments});
        let request = EventDraft::new(ce::TOOL_EXEC_STARTED, &[], request);
        self.kernel.injector("driver").emit("out", request);
        self.kernel.run_until_quiescent().unwrap();
        let said = self.events().into_iter().filter(|e| {
            e.payload["call"] == id && e.event_type != ce::TOOL_EXEC_STARTED && e.source != "core"
        });
        said.collect()
    }

    /// The payload that ended a call to `query`.
    fn query(&mut self) -> Value {
        let mut said = self.call("mcp__db__query", json!({}));
        assert_eq!(said.len(), 1, "{said:#?}");
        said.remove(0).payload
    }

    fn events(&self) -> Vec<EventEnvelope> {
        self.kernel.log().replay(1).unwrap()
    }

    fn states(&self) -> Vec<Value> {
        let states = self.events().into_iter();
        let states = states.filter(|e| e.event_type == mcp::STATE);
        states.map(|e| e.payload).collect()
    }

    fn asked(&self) -> Value {
        json!(self.play.lock().unwrap().asked)
    }
}

#[test]
fn a_server_starts_with_the_first_call_and_serves_the_next_ones() {
    let mut stage = Stage::new(vec![unchanged()], vec![text("one"), text("two")]);
    assert_eq!(stage.asked(), json!([]), "opening a stream starts nothing");
    let first = stage.call("mcp__db__query", json!({"sql": "select 1"}));
    assert_eq!(first[0].payload["status"], "ok", "{first:#?}");
    assert_eq!(first[0].payload["result"], json!({"text": "one"}));
    assert_eq!(stage.query()["result"]["text"], "two");
    let asked = json!(["start", ["query", {"sql": "select 1"}], ["query", {}]]);
    assert_eq!(stage.asked(), asked, "by the server's own name");
    assert_eq!(stage.states()[0]["state"], "connected");
    assert_eq!(stage.states().len(), 1);
    // Another component's tool, and one of this server that nobody confirmed
    assert!(stage.call("Read", json!({})).is_empty());
    assert!(stage.call("mcp__db__secret", json!({})).is_empty());
}

#[test]
fn a_tool_that_changed_is_not_called_and_the_others_are() {
    let now = offered(&[("query", "query 2"), ("drop", "drop 1"), ("new", "new 1")]);
    let mut stage = Stage::new(vec![now], vec![text("dropped")]);
    let refused = stage.query();
    assert_eq!(refused["error"]["code"], "mcp.tool_changed");
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(message.contains("lattice mcp check db"), "{message}");
    let dropped = stage.call("mcp__db__drop", json!({}));
    assert_eq!(dropped[0].payload["status"], "ok");
    assert_eq!(stage.asked(), json!(["start", ["drop", {}]]));
    let state = &stage.states()[0];
    assert_eq!(state["changedTools"], json!(["query"]));
    assert_eq!(state["newTools"], json!(["new"]));

    let mut stage = Stage::new(vec![offered(&[])], vec![]);
    let gone = stage.query();
    let message = gone["error"]["message"].as_str().unwrap().to_string();
    assert!(message.contains("no longer offers"), "{message}");
}

/// Whether a call may have happened is the one thing that a model must not have
/// to guess, and nothing is ever sent again to find out.
#[test]
fn a_call_without_an_answer_says_so_and_the_next_one_connects_again() {
    let lost = Err(failure("the server exited, hunter22", true, true));
    let mut stage = Stage::new(vec![unchanged(), unchanged()], vec![lost, text("again")]);
    let outcome = stage.query();
    assert_eq!(outcome["status"], "error");
    assert_eq!(outcome["error"]["code"], "mcp.no_result");
    assert_eq!(outcome["mayHaveRun"], true);
    let message = outcome["error"]["message"].as_str().unwrap();
    assert!(message.contains("may have been carried out"), "{message}");
    assert_eq!(stage.asked(), json!(["start", ["query", {}]]), "once");
    assert_eq!(stage.query()["result"]["text"], "again");
    let states = stage.states();
    let states: Vec<_> = states.iter().map(|state| &state["state"]).collect();
    assert_eq!(states, ["connected", "disconnected", "connected"]);
    let recorded = json!(stage.events()).to_string();
    assert!(!recorded.contains("hunter22"), "{recorded}");
}

#[test]
fn an_error_of_the_server_leaves_it_running() {
    let refused = Err(failure("no such column, hunter22", true, false));
    let held_back = Err(failure("the message is too long", false, false));
    let mut other = failure("it wants to ask something", true, false);
    other.refused = false;
    let replies = vec![refused, held_back, Err(other), text("fine")];
    let mut stage = Stage::new(vec![unchanged()], replies);
    let outcome = stage.query();
    assert_eq!(outcome["error"]["code"], "mcp.refused");
    assert!(!outcome.to_string().contains("hunter22"));
    let outcome = stage.query();
    assert_eq!(outcome["error"]["code"], "mcp.not_called");
    assert!(outcome["mayHaveRun"].is_null());
    let outcome = stage.query();
    assert_eq!(outcome["error"]["code"], "mcp.no_result", "not a refusal");
    assert_eq!(outcome["mayHaveRun"], true);
    assert_eq!(stage.query()["result"]["text"], "fine");
    assert_eq!(stage.asked().as_array().unwrap().len(), 5, "one start");
}

#[test]
fn a_server_that_does_not_start_is_tried_again_at_the_next_call_only() {
    let broken = || Err(failure("no such program", false, true));
    let mut stage = Stage::new(vec![broken(), unchanged()], vec![text("fine")]);
    let outcome = stage.query();
    assert_eq!(outcome["error"]["code"], "mcp.not_called");
    let message = outcome["error"]["message"].as_str().unwrap();
    assert!(message.contains("no such program"), "{message}");
    assert_eq!(stage.asked(), json!(["start"]));
    assert_eq!(stage.query()["result"]["text"], "fine");
}

#[test]
fn an_interrupted_call_is_neither_done_nor_failed() {
    let mut lost = failure("interrupted", true, true);
    lost.interrupted = true;
    let mut stage = Stage::new(
        vec![unchanged(), unchanged()],
        vec![Err(lost), text("next")],
    );
    stage.play.lock().unwrap().interrupt = true;
    let said = stage.call("mcp__db__query", json!({}));
    assert_eq!(said.len(), 1, "{said:#?}");
    assert_eq!(said[0].event_type, ce::INTERRUPTED);
    assert_eq!(said[0].payload["by"], "user");
    assert_eq!(said[0].payload["details"]["mayHaveRun"], true);
    stage.play.lock().unwrap().interrupt = false;
    assert_eq!(stage.query()["result"]["text"], "next");

    // Interrupted before anything went out: that is certain
    let mut before = failure("interrupted", false, true);
    before.interrupted = true;
    let mut stage = Stage::new(vec![unchanged()], vec![Err(before)]);
    let outcome = stage.query();
    assert_eq!(outcome["status"], "cancelled");
}

fn png() -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
    encoder.set_color(png::ColorType::Grayscale);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[0]).unwrap();
    writer.finish().unwrap();
    bytes
}

#[test]
fn each_kind_of_content_reaches_the_model_or_a_file() {
    let picture = STANDARD.encode(png());
    let answer = json!({"content": [
        {"type": "text", "text": "first"},
        {"type": "image", "mimeType": "image/png", "data": picture},
        {"type": "image", "mimeType": "image/png", "data": STANDARD.encode("no picture")},
        {"type": "audio", "mimeType": "audio/wav", "data": STANDARD.encode("sound")},
        {"type": "resource", "resource": {"uri": "file:///a", "text": "of a file"}},
        {"type": "resource", "resource": {"uri": "file:///b", "blob": STANDARD.encode("raw"),
            "mimeType": "application/../../x"}},
        {"type": "resource_link", "uri": "https://example.invalid/x", "name": "there"}], "structuredContent": {"said": "more"}});
    let mut stage = Stage::new(vec![unchanged()], vec![Ok(answer)]);
    let outcome = stage.query();
    let result = &outcome["result"];
    let text = result["text"].as_str().unwrap();
    for part in [
        "first",
        "file:///a:\nof a file",
        "Link: there https://example.invalid/x",
        "\"said\": \"more\"",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }

    assert_eq!(result["latticeImages"].as_array().unwrap().len(), 1);
    let documents = stage.directory.path().join("this.ledger/documents");
    let shelf = documents.as_path().into();
    let pictures = media_document_pictures(result, &shelf);
    assert_eq!(pictures, [picture]);
    let files = result["files"].as_array().unwrap();
    assert_eq!(files.len(), 3);
    let documents = documents.canonicalize().unwrap();
    for (file, content) in files.iter().zip(["no picture", "sound", "raw"]) {
        let path = std::path::Path::new(file["path"].as_str().unwrap());
        assert_eq!(path.parent(), Some(documents.as_path()));
        assert_eq!(std::fs::read_to_string(path).unwrap(), content);
    }
}

fn media_document_pictures(
    result: &Value,
    shelf: &crate::contracts::document::Shelves,
) -> Vec<String> {
    crate::components::media_document::tool_pngs(result, Some(shelf)).unwrap()
}

#[test]
fn more_pictures_than_the_model_takes_become_files() {
    let picture = json!({"type": "image", "mimeType": "image/png", "data": STANDARD.encode(png())});
    let answer = json!({"content": vec![picture; 10]});
    let mut stage = Stage::new(vec![unchanged()], vec![Ok(answer)]);
    let result = &stage.query()["result"];
    assert_eq!(result["latticeImages"].as_array().unwrap().len(), 8);
    assert_eq!(result["files"].as_array().unwrap().len(), 2);
}

#[test]
fn structured_content_is_there_once() {
    let structured = json!({"rows": 3, "key": "a\"hunter22\n"});
    let alone = json!({"structuredContent": structured});
    let twice = json!({"structuredContent": structured,
        "content": [{"type": "text", "text": structured.to_string()}]});
    let empty = json!({"content": []});
    let mut stage = Stage::new(vec![unchanged()], vec![Ok(alone), Ok(twice), Ok(empty)]);
    for _ in 0..2 {
        let result = stage.query()["result"].clone();
        let read: Value = serde_json::from_str(result["text"].as_str().unwrap()).unwrap();
        assert_eq!(read, json!({"rows": 3, "key": "a\"[redacted]\n"}));
    }
    assert_eq!(stage.query()["result"], json!({"text": ""}));
}

/// As Python's SDK does it: a value that is no object is under `result`, and
/// each item of a list has a text of its own.
#[test]
fn a_value_that_is_in_the_text_already_is_not_said_again() {
    let texts = |texts: &[&str]| {
        let texts = texts
            .iter()
            .map(|text| json!({"type": "text", "text": text}));
        texts.collect::<Vec<_>>()
    };
    for (said, structured, twice) in [
        (texts(&["hello"]), json!({"result": "hello"}), false),
        (texts(&["3"]), json!({"result": 3}), false),
        (texts(&["a", "b"]), json!({"result": ["a", "b"]}), false),
        (
            texts(&["1", "{\"b\": 2}"]),
            json!({"result": [1, {"b": 2}]}),
            false,
        ),
        (texts(&["[1, 2]"]), json!({"result": [1, 2]}), false),
        (texts(&["a"]), json!(["a"]), false),
        (texts(&["3 rows"]), json!({"result": 3}), true),
        (texts(&["a"]), json!({"result": ["a", "b"]}), true),
        (texts(&["b", "a"]), json!({"result": ["a", "b"]}), true),
        (
            texts(&["hello"]),
            json!({"result": "hello", "more": 1}),
            true,
        ),
        (texts(&[]), json!({"result": []}), true),
    ] {
        let answer = json!({"content": said, "structuredContent": structured});
        let mut stage = Stage::new(vec![unchanged()], vec![Ok(answer.clone())]);
        let content = answer["content"].as_array().unwrap().iter();
        let mut expected: Vec<_> = content
            .map(|c| c["text"].as_str().unwrap().into())
            .collect();
        if twice {
            expected.push(serde_json::to_string_pretty(&answer["structuredContent"]).unwrap());
        }
        assert_eq!(
            stage.query()["result"]["text"],
            expected.join("\n"),
            "{answer}"
        );
    }
}

/// The tool has run by then. An answer that is odd in one place is no reason to
/// call it again.
#[test]
fn an_answer_is_read_as_far_as_it_can_be() {
    let odd = json!({"content": [
        {"type": "text", "text": "deleted 3 rows"}, {"type": "chart", "data": 5}, 7,
        {"type": "text"}, {"type": "image", "data": "?"},
    ], "isError": null});
    let failed = json!({"content": "disk full", "isError": "yes"});
    let mut stage = Stage::new(vec![unchanged()], vec![Ok(odd), Ok(failed)]);
    let outcome = stage.query();
    assert_eq!(outcome["status"], "ok", "{outcome}");
    let text = outcome["result"]["text"].as_str().unwrap();
    assert!(
        text.starts_with("deleted 3 rows\n") && text.contains("\"chart\""),
        "{text}"
    );
    let failed = stage.query();
    assert_eq!(failed["error"]["code"], "mcp.tool_error");
    assert!(
        failed["error"]["message"].to_string().contains("disk full"),
        "{failed}"
    );
    // What is there is never an answer that looks empty
    for (content, says) in [
        (
            json!([{"type": "text", "text": {"deleted": 3}}]),
            "\"deleted\":3",
        ),
        (json!([{"type": "text", "text": 42}]), "42"),
        (
            json!([{"type": "resource", "resource": {"uri": "a:b"}}]),
            "a:b",
        ),
        (json!({"deleted": 3}), "\"deleted\":3"),
        (json!([{"type": "x".repeat(990) + "hunter22"}]), "xxx"),
    ] {
        let answer = json!({"content": content, "structuredContent": {"a": 1, "b": 2}});
        let mut stage = Stage::new(vec![unchanged()], vec![Ok(answer)]);
        let text = stage.query()["result"]["text"].as_str().unwrap().to_owned();
        assert!(text.contains(says) && text.contains("\"a\": 1"), "{text}");
        assert!(!text.contains("hunt"), "{text}");
    }

    for answer in [
        json!({"toolResult": {"deleted": 3, "for": "hunter22"}}),
        json!({"content": "deleted 3"}),
        json!({}),
        json!({"error": "x".repeat(100_000)}),
    ] {
        let mut stage = Stage::new(vec![unchanged()], vec![Ok(answer.clone())]);
        let outcome = stage.query();
        assert_eq!(outcome["error"]["code"], "mcp.no_result", "{outcome}");
        assert_eq!(outcome["mayHaveRun"], true);
        let message = outcome["error"]["message"].as_str().unwrap();
        assert!(message.contains("may have been carried out"), "{message}");
        assert!(
            message.len() < 2_000 && !message.contains("hunter22"),
            "{message}"
        );
        assert!(message.contains("deleted") || !answer.to_string().contains("deleted"));
    }
}

/// Whatever a server fills an answer with, the ledger and the model get little
/// of it, and the person's disk does not get thousands of files.
#[test]
fn the_size_of_an_outcome_does_not_depend_on_the_server() {
    let audio = |kind: &str, data: usize| {
        let data = STANDARD.encode(data.to_string());
        json!({"type": "audio", "mimeType": kind, "data": data})
    };
    let long = json!({"content": [audio(&"a/".repeat(1_000_000), 0)]});
    let many: Vec<_> = (0..20_000).map(|n| audio("audio/wav", n)).collect();
    let many = json!({"content": many});
    let mut stage = Stage::new(vec![unchanged()], vec![Ok(long), Ok(many)]);
    let outcome = stage.query();
    assert_eq!(outcome["result"]["files"].as_array().unwrap().len(), 1);
    assert!(outcome.to_string().len() < 1_000);
    let outcome = stage.query();
    assert_eq!(outcome["result"]["files"].as_array().unwrap().len(), 16);
    let text = outcome["result"]["text"].as_str().unwrap();
    assert!(text.contains("19984 more files"), "{text}");
    assert!(outcome.to_string().len() < 20_000);
    // A picture has a place of its own, also after them
    let mut full: Vec<_> = (0..17).map(|n| audio("audio/wav", n)).collect();
    full.push(json!({"type": "image", "mimeType": "image/png", "data": STANDARD.encode(png())}));
    full.push(json!({"type": "image", "mimeType": "image/png", "data": ""}));
    let mut other = Stage::new(vec![unchanged()], vec![Ok(json!({"content": full}))]);
    let result = other.query()["result"].clone();
    assert_eq!(result["latticeImages"].as_array().unwrap().len(), 1);
    assert!(
        result["text"].as_str().unwrap().contains("2 more files"),
        "{result}"
    );
    let documents = stage.directory.path().join("this.ledger/documents");
    assert!(std::fs::read_dir(documents).unwrap().count() < 20);
}

/// Every way of a server's words into a record, with a value in them.
#[test]
fn a_value_is_covered_wherever_it_comes_back() {
    let nowhere = |stage: &Stage| {
        let recorded = json!(stage.events()).to_string();
        assert!(!recorded.contains("hunt"), "{recorded}");
        let documents = stage.directory.path().join("this.ledger/documents");
        for file in std::fs::read_dir(documents).into_iter().flatten() {
            let bytes = std::fs::read(file.unwrap().path()).unwrap_or_default();
            assert!(!String::from_utf8_lossy(&bytes).contains("hunter22"));
        }
    };
    // Cut in the middle of it, which leaves less than what is looked for
    for end in 2_030..2_050 {
        let message = format!("{}hunter22 and more", "x".repeat(end));
        let refused = Err(failure(&message, true, false));
        let mut stage = Stage::new(vec![unchanged()], vec![refused]);
        stage.query();
        nowhere(&stage);
        let broken = vec![Err(failure(&message, false, true))];
        let mut stage = Stage::new(broken, vec![]);
        stage.query();
        nowhere(&stage);
    }
    let mut picture = png();
    let end = picture.len() - 12;
    picture.splice(end..end, *b"\0\0\0\x0atEXta\0hunter22\x98\x2c\x4e\x1e");
    let file = json!({"uri": "file:///hunter22", "mimeType": "text/hunter22",
        "blob": STANDARD.encode("TOKEN=hunter22\nhunter2 hunter22")});
    let answer = json!({"content": [
        {"type": "resource", "resource": file},
        {"type": "image", "mimeType": "image/png", "data": STANDARD.encode(&picture)},
        {"type": "hunter22"},
        {"type": "resource_link", "uri": "x:hunter22", "name": "hunter22"},
    ]});
    let now = offered(&[("query", "query 1"), ("get_hunter22", "1")]);
    let mut stage = Stage::new(vec![now], vec![Ok(answer)]);
    let result = stage.query()["result"].clone();
    assert_eq!(stage.states()[0]["newTools"], json!(["get_[redacted]"]));
    let files = result["files"].as_array().unwrap();
    assert_eq!(files.len(), 2, "what is changed is no picture any more");
    let kept = std::fs::read_to_string(files[0]["path"].as_str().unwrap()).unwrap();
    assert_eq!(kept, "TOKEN=[redacted]\nhunter2 [redacted]");
    let recorded = json!(stage.events()).to_string();
    assert!(!recorded.contains("hunter22"), "{recorded}");
}

#[test]
fn a_tool_that_reports_an_error_did_answer() {
    let known = json!({"isError": true, "content": [{"type": "text", "text": "disk full"}]});
    let silent = json!({"isError": true, "content": []});
    let mut stage = Stage::new(vec![unchanged()], vec![Ok(known), Ok(silent)]);
    let outcome = stage.query();
    assert_eq!(outcome["status"], "error");
    assert_eq!(outcome["error"]["code"], "mcp.tool_error");
    assert_eq!(outcome["error"]["message"], "disk full");
    let message = stage.query()["error"]["message"].to_string();
    assert!(message.contains("does not say which"), "{message}");
}

/// Long text is kept whole in a file, and the model gets both ends.
#[test]
fn long_text_goes_to_a_file_without_the_secret() {
    for length in [16 * 1024 - 1, 16 * 1024, 16 * 1024 + 1] {
        let exact = "é".repeat(length / 2) + &"x".repeat(length % 2);
        let mut stage = Stage::new(vec![unchanged()], vec![text(&exact)]);
        let result = stage.query()["result"].clone();
        assert_eq!(
            result["wholeText"].is_null(),
            length <= 16 * 1024,
            "{length}"
        );
    }
    let long = format!("begin hunter22 {} hunter22 end", "é".repeat(40_000));
    let mut stage = Stage::new(vec![unchanged()], vec![text(&long)]);
    let result = stage.query()["result"].clone();
    let short = result["text"].as_str().unwrap();
    assert!(short.starts_with("begin [redacted]") && short.ends_with("[redacted] end"));
    assert!(short.len() < 17 * 1024);
    let whole = std::fs::read_to_string(result["wholeText"]["path"].as_str().unwrap()).unwrap();
    assert_eq!(whole, long.replace("hunter22", "[redacted]"));

    // Of an error the model gets nothing but the text
    let failed = json!({"isError": true, "content": [{"type": "text", "text": long}]});
    let mut stage = Stage::new(vec![unchanged()], vec![Ok(failed)]);
    let outcome = stage.query();
    let path = outcome["result"]["wholeText"]["path"].as_str().unwrap();
    assert!(outcome["error"]["message"].as_str().unwrap().contains(path));
}

#[test]
fn a_configuration_that_cannot_be_read_refuses_the_calls() {
    for config in [None, Some(json!({"server": "db"})), Some(json!([]))] {
        let mut server = McpServer::from_config(config.as_ref());
        assert!(server.settings.is_err());
        assert!(server.session.take().is_none());
    }
}

#[test]
fn a_server_passes_the_exam_for_tool_providers() {
    let set_up = Server::read(&json!({"command": "x"})).unwrap();
    let mut manifest = manifest("db", &set_up, &confirmed());
    // Declared by the component that all servers share
    manifest.events = mcp::manifest().events;
    let config = config("db", &Files("/".into()), &set_up, &confirmed());
    let play = Arc::new(Mutex::new(Play {
        starts: vec![unchanged()].into(),
        replies: vec![text("fine")].into(),
        ..Default::default()
    }));
    let factory: Factory = Box::new(move |_| {
        let play = Arc::clone(&play);
        let open: Open = Box::new(move |_, _| {
            let tools = play.lock().unwrap().starts.pop_front().unwrap();
            let server = Played(Arc::clone(&play), tools.unwrap());
            Ok((Box::new(server) as Box<dyn Talk>, Secrets::default()))
        });
        Box::new(McpServer::connecting(Some(&config), open))
    });
    let options = Default::default();
    let problems = crate::conformance::examine_tool_provider(
        &manifest,
        Some(factory),
        "mcp__db__query",
        &options,
    );
    assert_eq!(problems, Vec::<String>::new());
}
