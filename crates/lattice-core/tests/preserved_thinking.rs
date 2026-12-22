//! Conversations with a model that ties its thinking to what came before it.
//!
//! The local endpoint applies the documented rule
//! (<https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks>):
//! it signs every thinking block over the system prompt, tools and messages
//! before it, and refuses a request that sends a block back after any of those
//! changed. The loop, the context gate and the adapter are the real ones, so
//! each test makes its change the way a conversation makes it.
//!
//! This is the documentation played locally. It is not evidence of what the
//! real endpoint does beyond what is written there.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;

use lattice_core::{
    anthropic_model, context_gate, core_events as ce, minimal_loop, AssemblyManifest, Component,
    ComponentInstance, ComponentManifest, Ctx, EventDraft, EventEnvelope, Factory, ForeignReaders,
    Kernel, KernelOptions, PortDecl, Wire,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const KEY: &str = "LATTICE_PRESERVED_THINKING_TEST_KEY";
const BETA: &str = "thinking-binding-controls-2026-08-01";
const BOUND: &str = "Invalid `signature` in `thinking` block. The block is bound to a different conversation. Remove the block, or set `thinking.block_binding.prefix_mismatch_behavior` to \"drop_block\".";
const SUMMARY: &str = "Done: looked twice\nState: idle\nOpen: none\nFacts: none";

// ---------------------------------------------------------------- endpoint

#[derive(Clone, Copy, PartialEq)]
enum Endpoint {
    /// The API itself, or a gateway that forwards everything.
    Direct,
    /// A gateway that forwards the body but not the beta header.
    LosesHeader,
    /// A gateway that forwards neither the header nor the setting.
    LosesSetting,
    /// A gateway that refuses a field it does not know, in its own words.
    RefusesSetting(u16),
    /// Answers every request with this 400.
    Always400(&'static str),
}

struct Reply {
    /// Its thinking comes sealed, as `redacted_thinking`.
    sealed: bool,
    text: &'static str,
    tool: Option<(&'static str, &'static str)>,
    input_tokens: u64,
}

fn calls(id: &'static str, tool: &'static str) -> Reply {
    Reply {
        sealed: false,
        text: "",
        tool: Some((id, tool)),
        input_tokens: 100,
    }
}

fn says(text: &'static str) -> Reply {
    Reply {
        sealed: false,
        text,
        tool: None,
        input_tokens: 100,
    }
}

impl Reply {
    fn using(mut self, input_tokens: u64) -> Self {
        self.input_tokens = input_tokens;
        self
    }

    fn sealed(mut self) -> Self {
        self.sealed = true;
        self
    }
}

/// One request as the endpoint saw it.
#[derive(Clone)]
struct Seen {
    /// `main` or `condense`: the two adapters of an assembly.
    path: String,
    header: bool,
    body: Value,
    /// The error it answered with, if it did.
    refused: Option<String>,
    /// Signatures that passed the check, and those it dropped when asked to.
    kept: Vec<String>,
    dropped: Vec<String>,
}

impl Seen {
    fn setting(&self) -> &Value {
        &self.body["thinking"]["block_binding"]["prefix_mismatch_behavior"]
    }

    fn thinking_sent(&self) -> usize {
        blocks(&self.body)
            .iter()
            .filter(|(_, _, block)| is_thinking(block))
            .count()
    }
}

struct Api {
    base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Api {
    fn start(endpoint: Endpoint, main: Vec<Reply>, condense: Vec<Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let record = Arc::clone(&seen);
        std::thread::spawn(move || {
            let mut scripts = HashMap::from([
                ("main".to_string(), VecDeque::from(main)),
                ("condense".to_string(), VecDeque::from(condense)),
            ]);
            for socket in listener.incoming() {
                let Ok(mut socket) = socket else { break };
                let (head, body) = read_request(&mut socket);
                let path = head.split('/').nth(1).unwrap_or_default().to_string();
                let mut request = Seen {
                    header: head.contains(BETA),
                    body: serde_json::from_str(&body).unwrap(),
                    path,
                    refused: None,
                    kept: Vec::new(),
                    dropped: Vec::new(),
                };
                let (status, answer) = match judge(endpoint, &mut request) {
                    Ok(()) => {
                        let reply = scripts.get_mut(&request.path).unwrap().pop_front();
                        let reply = reply.expect("the script covers every accepted request");
                        (200, stream(&request, &reply))
                    }
                    Err((status, message)) => {
                        request.refused = Some(message.clone());
                        let error = json!({"type": "error", "error": {
                            "type": "invalid_request_error", "message": message}});
                        (status, error.to_string())
                    }
                };
                // Recorded before it is answered, so a test that has the reply
                // also has the request.
                record.lock().unwrap().push(request);
                let _ = write!(
                    socket,
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            }
        });
        Self { base, seen }
    }

    fn seen(&self, path: &str) -> Vec<Seen> {
        let seen = self.seen.lock().unwrap();
        seen.iter().filter(|s| s.path == path).cloned().collect()
    }

    fn refused(&self, path: &str) -> usize {
        let seen = self.seen(path);
        seen.iter().filter(|s| s.refused.is_some()).count()
    }
}

fn read_request(socket: &mut TcpStream) -> (String, String) {
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut bytes = Vec::new();
    let mut byte = [0];
    while !bytes.ends_with(b"\r\n\r\n") {
        socket.read_exact(&mut byte).unwrap();
        bytes.push(byte[0]);
    }
    let head = String::from_utf8(bytes).unwrap().to_lowercase();
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let mut body = vec![0; length];
    socket.read_exact(&mut body).unwrap();
    (head, String::from_utf8(body).unwrap())
}

fn is_thinking(block: &Value) -> bool {
    matches!(
        block["type"].as_str(),
        Some("thinking" | "redacted_thinking")
    )
}

/// Every content block with its place, a plain string counting as one text.
fn blocks(body: &Value) -> Vec<(String, Value, Value)> {
    let mut all = Vec::new();
    for (at, message) in body["messages"].as_array().unwrap().iter().enumerate() {
        let content = match &message["content"] {
            Value::String(text) => vec![json!({"type": "text", "text": text})],
            content => content.as_array().unwrap().clone(),
        };
        for (index, block) in content.into_iter().enumerate() {
            let place = format!("messages.{at}.content.{index}");
            all.push((place, message["role"].clone(), block));
        }
    }
    all
}

fn digest(value: &Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string().as_bytes()))[..16].to_string()
}

/// What a thinking block is tied to: `system`, `tools` and the content before
/// it. Cache markers do not count, and neither does other thinking.
fn before(body: &Value, content: &[Value]) -> String {
    let mut system = body["system"].clone();
    for block in system.as_array_mut().into_iter().flatten() {
        block.as_object_mut().unwrap().remove("cache_control");
    }
    digest(&json!([system, body["tools"], content]))
}

/// The documented outcome for one request: accepted, or this error.
///
/// One rule is left out: most models that run this check also refuse
/// `thinking: disabled`. With thinking off, this is Claude Haiku 5.5.
fn judge(endpoint: Endpoint, request: &mut Seen) -> Result<(), (u16, String)> {
    let refuse = |message: String| Err((400, message));
    if let Endpoint::Always400(message) = endpoint {
        return refuse(message.to_string());
    }
    let header =
        request.header && !matches!(endpoint, Endpoint::LosesHeader | Endpoint::LosesSetting);
    let mut thinking = request.body["thinking"].clone();
    if endpoint == Endpoint::LosesSetting {
        if let Some(thinking) = thinking.as_object_mut() {
            thinking.remove("block_binding");
        }
    }
    let binding = thinking.get("block_binding");
    if let (Endpoint::RefusesSetting(status), Some(_)) = (endpoint, binding) {
        return Err((status, "unknown field in `thinking`".into()));
    }
    if binding.is_some() && (!header || thinking["type"] != "adaptive") {
        return refuse("thinking.block_binding: Extra inputs are not permitted".into());
    }
    let drop = binding.is_some_and(|b| b["prefix_mismatch_behavior"] == "drop_block");
    let mut content = Vec::new();
    for (place, role, block) in blocks(&request.body) {
        if !is_thinking(&block) {
            content.push(json!([role, block]));
            continue;
        }
        let Some(signature) = block["signature"].as_str().or(block["data"].as_str()) else {
            return refuse(format!("{place}.thinking.signature: Field required"));
        };
        let (prefix, previous) = signature.split_once('.').unwrap();
        // Each block after the first must follow the block it followed when
        // it was produced; earlier ones may be left out.
        let in_order = request
            .kept
            .last()
            .is_none_or(|last| previous == digest(&json!(last)));
        if prefix == before(&request.body, &content) && in_order {
            request.kept.push(signature.to_string());
        } else if drop {
            request.dropped.push(signature.to_string());
        } else {
            return refuse(format!("{place}: {BOUND}"));
        }
    }
    Ok(())
}

fn stream(request: &Seen, reply: &Reply) -> String {
    let mut events = vec![json!({"type": "message_start", "message": {
        "usage": {"input_tokens": reply.input_tokens}}})];
    let mut index = 0;
    let mut block = |start: Value, delta: Value| {
        events.push(json!({"type": "content_block_start", "index": index, "content_block": start}));
        if !delta.is_null() {
            events.push(json!({"type": "content_block_delta", "index": index, "delta": delta}));
        }
        events.push(json!({"type": "content_block_stop", "index": index}));
        index += 1;
    };
    if request.body["thinking"]["type"] != "disabled" {
        let content: Vec<Value> = blocks(&request.body)
            .into_iter()
            .filter(|(_, _, block)| !is_thinking(block))
            .map(|(_, role, block)| json!([role, block]))
            .collect();
        let signature = format!(
            "{}.{}",
            before(&request.body, &content),
            digest(&json!(request.kept.last()))
        );
        if reply.sealed {
            block(
                json!({"type": "redacted_thinking", "data": signature}),
                Value::Null,
            );
        } else {
            block(
                json!({"type": "thinking", "thinking": "", "signature": ""}),
                json!({"type": "signature_delta", "signature": signature}),
            );
        }
    }
    if !reply.text.is_empty() {
        block(
            json!({"type": "text", "text": ""}),
            json!({"type": "text_delta", "text": reply.text}),
        );
    }
    if let Some((id, tool)) = reply.tool {
        block(
            json!({"type": "tool_use", "id": id, "name": tool, "input": {}}),
            json!({"type": "input_json_delta", "partial_json": "{}"}),
        );
    }
    let stop = if reply.tool.is_some() {
        "tool_use"
    } else {
        "end_turn"
    };
    events.push(json!({"type": "message_delta", "delta": {"stop_reason": stop}}));
    events.push(json!({"type": "message_stop"}));
    events
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect()
}

// ---------------------------------------------------------------- assembly

/// Speaks for the person and shows nothing.
struct Ui;
impl Component for Ui {
    fn handle(&mut self, _: &str, _: &EventEnvelope, _: &mut Ctx) {}
}

/// Answers every tool call.
struct Tools;
impl Component for Tools {
    fn handle(&mut self, _: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        let call = &event.payload["call"];
        ctx.emit(
            "outcome",
            EventDraft::new(
                ce::TOOL_EXEC_COMPLETED,
                &[&event.id],
                json!({"call": call, "status": "ok", "result": format!("result of {call}")}),
            ),
        );
    }
}

struct Setup<'a> {
    finish: Value,
    gate: Value,
    condenser_thinking: Value,
    tools: &'a [&'a str],
    ledger: Option<&'a Path>,
    foreign: ForeignReaders,
}

impl Default for Setup<'_> {
    fn default() -> Self {
        Self {
            finish: Value::Null,
            gate: json!({}),
            condenser_thinking: json!(false),
            tools: &["look", "finish"],
            ledger: None,
            foreign: ForeignReaders::default(),
        }
    }
}

struct Chat {
    kernel: Kernel,
    notes: Arc<Mutex<Vec<String>>>,
}

fn start(api: &Api, setup: Setup) -> Chat {
    static KEY_SET: Once = Once::new();
    KEY_SET.call_once(|| std::env::set_var(KEY, "synthetic"));

    let ui = ComponentManifest {
        name: "ui".into(),
        entry: "builtin:ui".into(),
        outputs: vec![
            PortDecl::new("user", &[ce::USER_MESSAGE]),
            PortDecl::new("dial", &[ce::EXTERNAL_INPUT]),
        ],
        inputs: vec![PortDecl::new(
            "display",
            &[ce::OUTPUT_REPLY, ce::TURN_COMPLETED],
        )],
        ..Default::default()
    };
    let tools = ComponentManifest {
        name: "tools".into(),
        entry: "builtin:tools".into(),
        inputs: vec![PortDecl::new("execute", &[ce::TOOL_EXEC_STARTED])],
        outputs: vec![PortDecl::new("outcome", &[ce::TOOL_EXEC_COMPLETED])],
        tools: setup
            .tools
            .iter()
            .map(|name| {
                json!({"name": name, "description": format!("The {name} tool."),
                       "parameters": {"type": "object", "properties": {}}})
            })
            .collect(),
        ..Default::default()
    };
    let registry: HashMap<String, ComponentManifest> = [
        ui,
        tools,
        minimal_loop::manifest(),
        context_gate::manifest(),
        anthropic_model::manifest(),
    ]
    .into_iter()
    .map(|manifest| (manifest.name.clone(), manifest))
    .collect();
    let mut factories: HashMap<String, Factory> = HashMap::new();
    factories.insert("ui".into(), Box::new(|_| Box::new(Ui)));
    factories.insert("tools".into(), Box::new(|_| Box::new(Tools)));
    factories.insert(
        minimal_loop::NAME.into(),
        Box::new(|c| Box::new(minimal_loop::MinimalLoop::from_config(c))),
    );
    factories.insert(
        context_gate::NAME.into(),
        Box::new(|c| Box::new(context_gate::ContextGate::from_config(c))),
    );
    factories.insert(
        anthropic_model::NAME.into(),
        Box::new(|c| Box::new(anthropic_model::AnthropicModel::from_config(c))),
    );
    let mut gate = setup.gate;
    if gate["system"].is_null() {
        gate["system"] = json!("You run on {model}.");
    }
    gate["modelName"] = json!("first");
    let model = |path: &str, thinking: Value| {
        json!({"baseUrl": format!("{}/{path}", api.base), "apiKeyEnv": KEY,
               "model": "synthetic", "thinking": thinking, "prompt": null,
               "system": format!("Fallback instructions of {path}.")})
    };
    let assembly = AssemblyManifest {
        instances: [
            ("ui", ComponentInstance::new("ui", None)),
            ("tools", ComponentInstance::new("tools", None)),
            (
                "loop",
                ComponentInstance::new(minimal_loop::NAME, Some(json!({"finish": setup.finish}))),
            ),
            (
                "gate",
                ComponentInstance::new(context_gate::NAME, Some(gate)),
            ),
            (
                "model",
                ComponentInstance::new(anthropic_model::NAME, Some(model("main", json!("high")))),
            ),
            (
                "condenser",
                ComponentInstance::new(
                    anthropic_model::NAME,
                    Some(model("condense", setup.condenser_thinking)),
                ),
            ),
        ]
        .into_iter()
        .map(|(id, instance)| (id.to_string(), instance))
        .collect(),
        wires: vec![
            Wire::new("ui.user", "loop.input"),
            Wire::new("ui.dial", "gate.dial"),
            Wire::new("loop.ask", "gate.ask"),
            Wire::new("gate.forward", "model.request"),
            Wire::new("model.result", "loop.model"),
            Wire::new("gate.condense", "condenser.request"),
            Wire::new("condenser.result", "gate.condensed"),
            Wire::new("gate.summary", "gate.handoff"),
            Wire::new("gate.decision", "gate.handoff"),
            Wire::new("gate.interrupted", "loop.faults"),
            Wire::new("loop.run", "tools.execute"),
            Wire::new("tools.outcome", "loop.tools"),
            Wire::new("loop.out", "ui.display"),
        ],
    };
    let options = KernelOptions {
        stream: setup.ledger.map(|_| "st_preserved".to_string()),
        log_file: setup.ledger.map(Path::to_path_buf),
        ..Default::default()
    };
    let mut kernel =
        Kernel::start_with_foreign(&assembly, &registry, &mut factories, options, setup.foreign)
            .unwrap();
    let notes: Arc<Mutex<Vec<String>>> = Arc::default();
    let heard = Arc::clone(&notes);
    // Like a frontend: notices of background work are not for the person.
    kernel.set_notice_handler(move |_, payload| {
        if let (Some(note), None) = (payload["note"].as_str(), payload.get("purpose")) {
            heard.lock().unwrap().push(note.to_string());
        }
    });
    Chat { kernel, notes }
}

impl Chat {
    /// One turn, which must end without an error. Returns the reply.
    fn say(&mut self, text: &str) -> Value {
        let reply = self.try_say(text);
        assert!(reply["error"].is_null(), "the turn failed: {reply}");
        assert_eq!(reply["cancelled"], false, "the turn was cut off: {reply}");
        reply
    }

    fn try_say(&mut self, text: &str) -> Value {
        let ui = self.kernel.injector("ui");
        ui.emit(
            "user",
            EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": text})),
        );
        self.kernel.run_until_quiescent().unwrap();
        let replies = self.recorded(ce::OUTPUT_REPLY);
        replies.last().expect("the turn ended").payload.clone()
    }

    fn dial(&mut self, payload: Value) {
        let ui = self.kernel.injector("ui");
        ui.emit("dial", EventDraft::new(ce::EXTERNAL_INPUT, &[], payload));
        self.kernel.run_until_quiescent().unwrap();
    }

    fn recorded(&self, kind: &str) -> Vec<EventEnvelope> {
        let events = self.kernel.log().replay(1).unwrap();
        events
            .into_iter()
            .filter(|event| event.event_type == kind)
            .collect()
    }

    fn notes(&self) -> Vec<String> {
        self.notes.lock().unwrap().clone()
    }
}

/// The change was refused once, the adapter recovered, and every request from
/// then on asked the endpoint to drop what no longer matches.
fn assert_recovered(api: &Api) {
    let seen = api.seen("main");
    let at = seen
        .iter()
        .position(|s| s.refused.is_some())
        .expect("the change reaches a thinking block");
    assert!(seen[at]
        .refused
        .as_ref()
        .unwrap()
        .contains("bound to a different conversation"));
    for request in &seen[..=at] {
        assert!(request.setting().is_null() && !request.header);
    }
    assert!(seen.len() > at + 1, "the refused request was sent again");
    for request in &seen[at + 1..] {
        assert_eq!(request.refused, None);
        assert_eq!(request.setting(), "drop_block");
        assert_eq!(request.body["thinking"]["type"], "adaptive");
        assert_eq!(request.body["output_config"]["effort"], "high");
        assert!(request.header);
    }
    assert!(!seen[at + 1].dropped.is_empty());
    // The same conversation, only asked for differently.
    assert_eq!(seen[at].body["messages"], seen[at + 1].body["messages"]);
}

// ------------------------------------------------- every change that matters

#[test]
fn shortened_tool_results() {
    let api = Api::start(
        Endpoint::Direct,
        vec![
            calls("a", "look"),
            calls("b", "look").using(900),
            says("two looks"),
            calls("c", "look").sealed(),
            calls("d", "look"),
            says("four looks"),
        ],
        vec![],
    );
    let mut chat = start(
        &api,
        Setup {
            gate: json!({"profile": {"contextWindow": 1000}, "keepRecentTools": 1}),
            ..Default::default()
        },
    );
    assert_eq!(chat.say("look twice")["text"], "two looks");
    assert_eq!(chat.recorded(context_gate::DECISION).len(), 1);
    assert_eq!(chat.say("look twice more")["text"], "four looks");
    assert_recovered(&api);

    // Only `b` was thought up after the text that changed. What was thought
    // before it and since then still reaches the model.
    let last = api.seen("main").pop().unwrap();
    assert_eq!((last.kept.len(), last.dropped.len()), (3, 1));
    // The ledger keeps all of it, whatever the requests left out.
    let answers = chat.recorded(ce::MODEL_CALL_COMPLETED);
    assert_eq!(answers.len(), 6);
    for answer in answers {
        let opaque = &answer.payload["reasoning"][0]["opaque"];
        assert!(opaque["signature"].is_string() || opaque["data"].is_string());
    }
    assert_eq!(chat.notes().len(), 1, "said once: {:?}", chat.notes());
}

/// The call that writes the summary sends old turns under other instructions
/// and without tools; the turns kept after it then follow a summary.
fn check_summary(condenser_thinking: Value) -> (Api, Chat) {
    let api = Api::start(
        Endpoint::Direct,
        vec![
            calls("a", "look"),
            calls("b", "look"),
            calls("c", "look").using(900),
            says("three looks"),
            says("still here"),
        ],
        vec![says(SUMMARY)],
    );
    let mut chat = start(
        &api,
        Setup {
            gate: json!({"profile": {"contextWindow": 1000}, "condense": true,
                         "keepRecentParts": 2, "minCondense": 2}),
            condenser_thinking,
            ..Default::default()
        },
    );
    assert_eq!(chat.say("look three times")["text"], "three looks");
    assert_eq!(chat.recorded(context_gate::SUMMARY).len(), 1);
    assert_eq!(chat.say("and now?")["text"], "still here");
    assert_recovered(&api);
    assert_eq!(api.refused("condense"), 1);
    (api, chat)
}

#[test]
fn a_summary_written_with_thinking_off() {
    let (api, chat) = check_summary(json!(false));
    // The setting is not allowed with thinking off, so the thinking is left
    // out instead, and only the thinking.
    let seen = api.seen("condense");
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[1].body["thinking"], json!({"type": "disabled"}));
    assert!(!seen[1].header);
    assert!(seen[0].thinking_sent() > 0);
    assert_eq!(seen[1].thinking_sent(), 0);
    let rest = |seen: &Seen| -> Vec<Value> {
        blocks(&seen.body)
            .into_iter()
            .filter(|(_, _, block)| !is_thinking(block))
            .map(|(_, role, block)| json!([role, block]))
            .collect()
    };
    assert_eq!(rest(&seen[0]), rest(&seen[1]));
    // Background work does not talk to the person: one note, from the reply.
    assert_eq!(chat.notes().len(), 1, "{:?}", chat.notes());
}

#[test]
fn a_summary_written_with_thinking_on() {
    let (api, _) = check_summary(Value::Null);
    let seen = api.seen("condense");
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[1].setting(), "drop_block");
    assert_eq!(seen[1].body["thinking"]["type"], "adaptive");
}

#[test]
fn a_changed_system_prompt() {
    let api = Api::start(
        Endpoint::Direct,
        vec![
            calls("a", "look"),
            says("one look"),
            calls("b", "look"),
            says("two looks"),
        ],
        vec![],
    );
    let mut chat = start(&api, Setup::default());
    chat.say("look");
    chat.dial(json!({"channel": context_gate::MODEL_CHANNEL, "model": "second"}));
    assert_eq!(chat.say("look again")["text"], "two looks");
    assert_recovered(&api);
    let last = api.seen("main").pop().unwrap();
    assert_eq!(last.body["system"][0]["text"], "You run on second.");
    assert_eq!((last.kept.len(), last.dropped.len()), (1, 1));
}

#[test]
fn a_changed_tool_list() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = dir.path().join("tools.jsonl");
    let api = Api::start(
        Endpoint::Direct,
        vec![
            calls("a", "look"),
            says("one look"),
            calls("b", "listen"),
            says("heard it"),
        ],
        vec![],
    );
    let with = |tools: &'static [&'static str]| Setup {
        tools,
        ledger: Some(&ledger),
        ..Default::default()
    };
    let mut chat = start(&api, with(&["look"]));
    chat.say("look");
    drop(chat);
    let mut chat = start(&api, with(&["look", "listen"]));
    assert_eq!(chat.say("now listen")["text"], "heard it");
    assert_recovered(&api);
}

#[test]
fn a_round_limit_that_takes_tools_away() {
    let api = Api::start(
        Endpoint::Direct,
        vec![
            calls("a", "look"),
            calls("b", "finish"),
            calls("c", "look"),
            calls("d", "finish"),
        ],
        vec![],
    );
    let mut chat = start(
        &api,
        Setup {
            finish: json!({"tools": ["finish"], "maxToolRounds": 1}),
            ..Default::default()
        },
    );
    assert_eq!(chat.say("go")["finishedBy"]["call"], "b");
    // The next turn offers everything again: a second change, not refused.
    assert_eq!(chat.say("go on")["finishedBy"]["call"], "d");
    assert_recovered(&api);
}

#[test]
fn a_reminder_sent_only_once() {
    let api = Api::start(
        Endpoint::Direct,
        vec![
            says("done, I think"),
            calls("a", "look"),
            calls("b", "finish"),
        ],
        vec![],
    );
    let mut chat = start(
        &api,
        Setup {
            finish: json!({"tools": ["finish"], "require": {"reminder": "Use finish."}}),
            ..Default::default()
        },
    );
    assert_eq!(chat.say("go")["finishedBy"]["call"], "b");
    assert_recovered(&api);
}

#[test]
fn a_side_conversation_whose_parent_moved_on() {
    let parent_api = Api::start(Endpoint::Direct, vec![says("one"), says("two")], vec![]);
    let mut parent = start(&parent_api, Setup::default());
    parent.say("first question");
    let api = Api::start(
        Endpoint::Direct,
        vec![calls("a", "look"), says("one look"), says("two")],
        vec![],
    );
    let mut side = start(
        &api,
        Setup {
            foreign: Arc::new(HashMap::from([(
                "parent".to_string(),
                parent.kernel.log().reader(),
            )])),
            ..Default::default()
        },
    );
    side.say("what is going on?");
    parent.say("second question");
    assert_eq!(side.say("and now?")["text"], "two");
    assert_recovered(&api);
}

// --------------------------------------------- when the setting cannot help

/// A turn with a tool, then a changed system prompt, then two more turns.
fn after_a_change(endpoint: Endpoint, change: Value) -> (Api, Chat) {
    let api = Api::start(
        endpoint,
        vec![
            calls("a", "look"),
            says("one look"),
            calls("b", "look"),
            says("two looks"),
            calls("c", "look"),
            says("three looks"),
        ],
        vec![],
    );
    let mut chat = start(&api, Setup::default());
    chat.say("look");
    chat.dial(json!({"channel": context_gate::MODEL_CHANNEL, "model": "second"}));
    chat.dial(change);
    assert_eq!(chat.say("look again")["text"], "two looks");
    (api, chat)
}

/// Gateways that a request with the setting does not get through.
const WITHOUT_SETTING: [Endpoint; 4] = [
    Endpoint::LosesHeader,
    Endpoint::LosesSetting,
    Endpoint::RefusesSetting(400),
    Endpoint::RefusesSetting(422),
];

#[test]
fn gateways_that_do_not_take_the_setting() {
    for endpoint in WITHOUT_SETTING {
        let (api, mut chat) = after_a_change(endpoint, json!({"channel": "none"}));
        assert_eq!(chat.say("once more")["text"], "three looks");
        let seen = api.seen("main");
        // As recorded, with the setting, and then without earlier thinking.
        assert_eq!(api.refused("main"), 2);
        assert!(seen[2].refused.is_some() && seen[2].setting().is_null());
        assert!(seen[3].refused.is_some() && seen[3].setting() == "drop_block");
        for request in &seen[4..] {
            assert_eq!(request.refused, None);
            assert_eq!(request.thinking_sent(), 0);
            assert!(!request.header && request.body.get("thinking").is_none());
        }
        assert_eq!(chat.notes().len(), 1, "{:?}", chat.notes());
    }
}

fn effort(value: Value) -> Value {
    json!({"channel": context_gate::EFFORT_CHANNEL, "value": value})
}

/// The first refusal comes with thinking off, when the setting is not sent. So
/// it is not known yet that the gateway does not take it.
#[test]
fn such_gateways_once_thinking_is_on_again() {
    for endpoint in WITHOUT_SETTING {
        let (api, mut chat) = after_a_change(endpoint, effort(json!(false)));
        assert_eq!(api.refused("main"), 1);
        chat.dial(effort(json!("high")));
        assert_eq!(chat.say("once more")["text"], "three looks");
        assert_eq!(api.refused("main"), 2);
    }
}

#[test]
fn thinking_turned_off_and_on_again() {
    let (api, mut chat) = after_a_change(Endpoint::Direct, effort(json!(false)));
    assert_eq!(api.refused("main"), 1);
    for request in &api.seen("main")[3..] {
        assert_eq!(request.body["thinking"], json!({"type": "disabled"}));
        assert_eq!(request.thinking_sent(), 0);
        assert!(!request.header);
    }
    chat.dial(effort(json!("high")));
    assert_eq!(chat.say("once more")["text"], "three looks");
    assert_eq!(api.refused("main"), 1);
    let last = api.seen("main").pop().unwrap();
    assert_eq!(last.setting(), "drop_block");
    assert_eq!((last.kept.len(), last.dropped.len()), (1, 1));
}

// ------------------------------------------------- nothing else is affected

#[test]
fn a_conversation_that_only_grows_is_sent_as_before() {
    let api = Api::start(
        Endpoint::Direct,
        vec![
            calls("a", "look"),
            calls("b", "look"),
            says("two looks"),
            calls("c", "look"),
            says("three looks"),
        ],
        vec![],
    );
    let mut chat = start(&api, Setup::default());
    chat.say("look twice");
    chat.say("once more");
    let seen = api.seen("main");
    assert_eq!(seen.len(), 5);
    for request in &seen {
        assert_eq!(request.refused, None);
        assert!(!request.header && request.body.get("thinking").is_none());
    }
    assert_eq!(seen[4].kept.len(), 3);
    assert!(chat.notes().is_empty());
}

#[test]
fn other_refusals_are_reported_without_another_request() {
    let unrelated = "messages.1.content.0: Invalid `signature` in `thinking` block";
    let api = Api::start(Endpoint::Always400(unrelated), vec![], vec![]);
    let mut chat = start(&api, Setup::default());
    let reply = chat.try_say("hello");
    assert_eq!(reply["error"]["code"], "provider.bad_request");
    assert_eq!(api.seen("main").len(), 1);
    assert!(chat.notes().is_empty());
}

#[test]
fn a_refusal_that_nothing_helps_is_reported() {
    // No thinking to leave out: the same request again could not succeed.
    let api = Api::start(Endpoint::Always400(BOUND), vec![], vec![]);
    let mut chat = start(&api, Setup::default());
    let reply = chat.try_say("hello");
    let message = reply["error"]["message"].as_str().unwrap();
    assert!(message.contains("bound to a different conversation"));
    assert_eq!(api.seen("main").len(), 1);
    assert!(chat.notes().is_empty());
}
