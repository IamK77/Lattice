//! Conversations with models that are particular about thinking: most tie it
//! to what came before it, some always think, and all want it signed.
//!
//! The endpoint is the documentation played locally, see [`claude_api`]. The
//! loop, the context gate and the adapter are the real ones, so each test makes
//! its change the way a conversation makes it.

mod claude_api;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, Once};

use lattice_core::{
    anthropic_model, context_gate, core_events as ce, minimal_loop, AssemblyManifest, Component,
    ComponentInstance, ComponentManifest, Ctx, EventDraft, EventEnvelope, Factory, ForeignReaders,
    Kernel, KernelOptions, PortDecl, Wire,
};
use serde_json::{json, Value};

use claude_api::{blocks, calls, is_thinking, says, Api, Endpoint, Seen, BOUND, SUMMARY};

const KEY: &str = "LATTICE_PRESERVED_THINKING_TEST_KEY";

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
        // A limit for a call that does not think may be small.
        let most = if thinking == json!(false) { 1024 } else { 4096 };
        json!({"baseUrl": format!("{}/{path}", api.base), "apiKeyEnv": KEY,
               "model": "synthetic", "thinking": thinking, "prompt": null, "maxTokens": most,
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

/// A small window, and a summary once it is nearly full.
fn summarizing(condenser_thinking: Value) -> Setup<'static> {
    Setup {
        gate: json!({"profile": {"contextWindow": 1000}, "condense": true,
                     "keepRecentParts": 2, "minCondense": 2}),
        condenser_thinking,
        ..Default::default()
    }
}

/// The call that writes the summary sends old turns under other instructions
/// and without tools; the turns kept after it then follow a summary.
fn check_summary(endpoint: Endpoint, condenser_thinking: Value) -> (Api, Chat) {
    let api = Api::start(
        endpoint,
        vec![
            calls("a", "look"),
            calls("b", "look"),
            calls("c", "look").using(900),
            says("three looks"),
            says("still here"),
        ],
        vec![says(SUMMARY)],
    );
    let mut chat = start(&api, summarizing(condenser_thinking));
    assert_eq!(chat.say("look three times")["text"], "three looks");
    assert_eq!(chat.recorded(context_gate::SUMMARY).len(), 1);
    assert_eq!(chat.say("and now?")["text"], "still here");
    assert_recovered(&api);
    (api, chat)
}

#[test]
fn a_summary_written_with_thinking_off() {
    let (api, chat) = check_summary(Endpoint::Direct, json!(false));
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
    let (api, _) = check_summary(Endpoint::Direct, Value::Null);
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

/// What is old enough to be summarized can stop at an answer of the model. A
/// request may not end there.
#[test]
fn a_summary_of_turns_that_end_with_an_answer() {
    let api = Api::start(
        Endpoint::Direct,
        vec![says("one").using(900), says("two")],
        vec![says(SUMMARY)],
    );
    let mut setup = summarizing(json!(false));
    setup.gate["keepRecentParts"] = json!(1);
    let mut chat = start(&api, setup);
    chat.say("first");
    assert_eq!(chat.say("second")["text"], "two");
    assert_eq!(chat.recorded(context_gate::SUMMARY).len(), 1);
    let request = &api.seen("condense")[0].body["messages"];
    let roles: Vec<_> = request
        .as_array()
        .unwrap()
        .iter()
        .map(|m| &m["role"])
        .collect();
    assert_eq!(roles, ["user", "assistant", "user"]);
    // What asks for the summary is no part of what the summary replaces.
    let summary = &chat.recorded(context_gate::SUMMARY)[0];
    assert_eq!(summary.payload["covers"].as_array().unwrap().len(), 2);
}

// --------------------------------------------- a model that always thinks

#[test]
fn a_summary_from_a_model_that_always_thinks() {
    for endpoint in [Endpoint::AlwaysThinks, Endpoint::BetweenTools] {
        let (api, chat) = check_summary(endpoint, json!(false));
        let seen = api.seen("condense");
        // Thinking off, then as recorded, then without what no longer matches.
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[0].body["thinking"], json!({"type": "disabled"}));
        for request in &seen[1..] {
            assert_eq!(request.body["output_config"], json!({"effort": "low"}));
            // 1024 tokens would be gone before the summary begins.
            assert!(request.body["max_tokens"].as_u64().unwrap() > 4096);
        }
        assert!(seen[1].body.get("thinking").is_none());
        assert_eq!(seen[2].setting(), "drop_block");
        assert_eq!(chat.notes().len(), 1, "{:?}", chat.notes());
    }
}

#[test]
fn thinking_turned_off_for_a_model_that_always_thinks() {
    let api = Api::start(
        Endpoint::AlwaysThinks,
        vec![says("one"), says("two"), says("three"), says("four")],
        vec![],
    );
    let mut chat = start(&api, Setup::default());
    chat.say("first");
    chat.dial(effort(json!(false)));
    assert_eq!(chat.say("second")["text"], "two");
    assert_eq!(chat.say("third")["text"], "three");
    assert_eq!(chat.notes().len(), 1, "said once: {:?}", chat.notes());
    assert!(chat.notes()[0].contains("cannot turn thinking off"));
    // Another level is that level, not what replaced `off`.
    chat.dial(effort(json!("max")));
    assert_eq!(chat.say("fourth")["text"], "four");
    let seen = api.seen("main");
    let efforts: Vec<_> = seen
        .iter()
        .map(|s| &s.body["output_config"]["effort"])
        .collect();
    assert_eq!(
        efforts,
        [
            &json!("high"),
            &Value::Null,
            &json!("low"),
            &json!("low"),
            &json!("max")
        ]
    );
    assert_eq!(api.refused("main"), 1);
}

/// Only a way that worked is kept for the next request.
#[test]
fn what_did_not_help_is_not_kept() {
    let api = Api::start(Endpoint::RefusesEffort, vec![], vec![]);
    let mut chat = start(&api, Setup::default());
    chat.dial(effort(json!(false)));
    for _ in 0..2 {
        let reply = chat.try_say("hello");
        let message = reply["error"]["message"].as_str().unwrap();
        assert!(message.contains("output_config"), "{message}");
    }
    let seen = api.seen("main");
    assert_eq!(seen.len(), 4);
    for tries in seen.chunks(2) {
        assert_eq!(tries[0].body["thinking"], json!({"type": "disabled"}));
        assert!(tries[1].body.get("thinking").is_none());
    }
    assert!(chat.notes().is_empty());
}

// --------------------------------------------- thinking without a signature

#[test]
fn a_tool_turn_without_thinking() {
    let api = Api::start(
        Endpoint::Direct,
        vec![
            calls("a", "look"),
            calls("b", "look").unthought(),
            calls("c", "look"),
            says("three looks"),
            says("still here"),
        ],
        vec![],
    );
    let mut chat = start(&api, Setup::default());
    assert_eq!(chat.say("look three times")["text"], "three looks");
    assert_eq!(chat.say("and now?")["text"], "still here");
    let seen = api.seen("main");
    let refusal = seen[2].refused.as_ref().unwrap();
    assert!(refusal.contains("signature: Field required"), "{refusal}");
    assert_eq!(api.refused("main"), 1);
    // Only the block without a signature is gone, and nothing else is asked for.
    assert_eq!(seen[2].thinking_sent(), 2);
    assert_eq!(seen[3].thinking_sent(), 1);
    let last = seen.last().unwrap();
    assert_eq!(last.kept.len(), 2);
    assert!(last.body.get("thinking").is_none() && !last.header);
    assert!(chat.notes().is_empty(), "nothing was lost");
}

#[test]
fn an_endpoint_that_needs_thinking_on_tool_turns() {
    let api = Api::start(
        Endpoint::NeedsThinking,
        vec![
            calls("a", "look"),
            calls("b", "look").unthought(),
            calls("c", "look").using(900),
            says("three looks"),
            calls("d", "look").unthought(),
            says("still here"),
        ],
        vec![says(SUMMARY)],
    );
    let mut chat = start(&api, summarizing(json!(false)));
    assert_eq!(chat.say("look three times")["text"], "three looks");
    chat.dial(effort(json!(false)));
    assert_eq!(chat.say("and now?")["text"], "still here");
    // It gets what it always got: nothing is refused, so nothing changes.
    assert_eq!(api.refused("main") + api.refused("condense"), 0);
    let condense = api.seen("condense");
    assert_eq!(condense.len(), 1);
    assert_eq!(condense[0].body["thinking"], json!({"type": "disabled"}));
    assert_eq!(condense[0].body["max_tokens"], 1024);
    let last = api.seen("main").pop().unwrap();
    assert_eq!(last.body["thinking"], json!({"type": "disabled"}));
    assert!(last.thinking_sent() > 0);
    assert!(chat.notes().is_empty());
}

/// A conversation that began on another service goes on with Claude.
#[test]
fn thinking_recorded_without_a_signature() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = dir.path().join("moved.jsonl");
    let kept = || Setup {
        ledger: Some(&ledger),
        ..Default::default()
    };
    let other = Api::start(
        Endpoint::NeedsThinking,
        vec![calls("a", "look"), says("one look")],
        vec![],
    );
    let mut chat = start(&other, kept());
    chat.say("look");
    drop(chat);
    let api = Api::start(
        Endpoint::AlwaysThinks,
        vec![calls("b", "look"), says("two looks")],
        vec![],
    );
    let mut chat = start(&api, kept());
    assert_eq!(chat.say("look again")["text"], "two looks");
    assert_eq!(api.refused("main"), 1);
    assert_eq!(api.seen("main").pop().unwrap().kept.len(), 1);
    let first = &chat.recorded(ce::MODEL_CALL_COMPLETED)[0];
    assert_eq!(first.payload["reasoning"][0]["text"], "a thought");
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
