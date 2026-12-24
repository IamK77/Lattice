//! Tools that are no shell but still ask, through the real gate: rules by name,
//! permission for a conversation, and where nobody can be asked.
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use lattice::components::{operation_policy as op, silent_ui};
use lattice::{
    core_events as ce, AssemblyManifest, Component, ComponentInstance, ComponentManifest, Ctx,
    EventDraft, EventEnvelope, Factory, Kernel, KernelOptions, PortDecl, Wire,
};
use serde_json::{json, Value};

/// Does whatever reaches it.
struct Tools;
impl Component for Tools {
    fn handle(&mut self, _: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        let done = json!({"call": event.payload["call"], "status": "ok", "result": "done"});
        let done = EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[&event.id], done);
        ctx.emit("outcome", done);
    }
}

fn start(path: Option<&Path>, config: Value) -> Kernel {
    let mut ui = silent_ui::manifest();
    let call = PortDecl::new("call", &[ce::TOOL_EXEC_STARTED]);
    ui.outputs.push(call);
    let tools = ComponentManifest {
        name: "tools".into(),
        inputs: vec![PortDecl::new("execute", &[ce::TOOL_EXEC_STARTED])],
        outputs: vec![PortDecl::new("outcome", &[ce::TOOL_EXEC_COMPLETED])],
        ..Default::default()
    };
    let registry = [ui, tools, op::manifest()].map(|part| (part.name.clone(), part));
    let factories: [(String, Factory); 3] = [
        (
            silent_ui::NAME.into(),
            Box::new(|_| Box::new(silent_ui::SilentUi::new(Arc::new(Mutex::new(vec![]))))),
        ),
        ("tools".into(), Box::new(|_| Box::new(Tools))),
        (
            op::NAME.into(),
            Box::new(|c| Box::new(op::OperationPolicy::from_config(c))),
        ),
    ];
    let parts = [
        ("ui", silent_ui::NAME, None),
        ("tools", "tools", None),
        ("operations", op::NAME, Some(config)),
    ];
    let assembly = AssemblyManifest {
        instances: parts
            .map(|(id, part, config)| (id.to_string(), ComponentInstance::new(part, config)))
            .into(),
        wires: vec![
            Wire::new("ui.call", "operations.review"),
            Wire::new("operations.forward", "tools.execute"),
            Wire::new("ui.answer", "operations.answer"),
            Wire::new("ui.interrupt", "operations.control"),
        ],
    };
    let options = KernelOptions {
        stream: Some("permission".into()),
        log_file: path.map(Path::to_path_buf),
        ..KernelOptions::default()
    };
    let mut factories: HashMap<String, Factory> = factories.into();
    Kernel::start(&assembly, &registry.into(), &mut factories, options).unwrap()
}

fn events(kernel: &Kernel) -> Vec<EventEnvelope> {
    kernel.log().replay(1).unwrap()
}

/// How a call ended: `None` while it waits for a person.
fn call(kernel: &mut Kernel, id: &str, tool: &str, arguments: Value) -> Option<Value> {
    let request = json!({"call": id, "tool": tool, "arguments": arguments});
    let request = EventDraft::new(ce::TOOL_EXEC_STARTED, &[], request);
    kernel.injector("ui").emit("call", request);
    settled(kernel, id)
}

fn settled(kernel: &mut Kernel, id: &str) -> Option<Value> {
    kernel.run_until_quiescent().unwrap();
    let all = events(kernel);
    assert!(all.iter().all(|e| e.event_type != ce::ERROR), "{all:#?}");
    let outcomes: Vec<_> = all
        .into_iter()
        .filter(|e| e.event_type == ce::TOOL_EXEC_COMPLETED && e.payload["call"] == id)
        .collect();
    assert!(outcomes.len() < 2, "one outcome: {outcomes:#?}");
    outcomes.into_iter().next().map(|event| event.payload)
}

fn question(kernel: &Kernel) -> EventEnvelope {
    let asked = |e: &EventEnvelope| e.event_type == op::AUTH_REQUESTED;
    events(kernel).into_iter().rfind(asked).unwrap()
}

fn answer(kernel: &mut Kernel, id: &str, approve: bool, scope: &str) -> Option<Value> {
    let request = question(kernel).id;
    let said = json!({"channel": op::ANSWER_CHANNEL, "request": request,
        "approve": approve, "scope": scope});
    let said = EventDraft::new(ce::EXTERNAL_INPUT, &[], said);
    kernel.injector("ui").emit("answer", said);
    settled(kernel, id)
}

fn ran(outcome: Option<Value>) -> bool {
    outcome.is_some_and(|outcome| outcome["status"] == "ok")
}

/// The rules of an assembly with one server, and this version of its tool.
fn rules(fingerprint: &str) -> Value {
    json!([
        {"tool": "mcp__*", "decision": "prompt"},
        {"tool": "mcp__db__query", "decision": "prompt", "fingerprint": fingerprint,
            "origin": {"server": "db", "tool": "query"}},
        {"tool": "mcp__db__status", "decision": "allow", "fingerprint": "s"},
        {"tool": "mcp__db__drop", "decision": "forbidden"},
    ])
}

#[test]
fn a_rule_decides_and_the_whole_name_comes_first() {
    let mut kernel = start(None, json!({"stance": "ask", "toolRules": rules("1")}));
    assert!(ran(call(&mut kernel, "other", "Read", json!({}))));
    assert!(ran(call(
        &mut kernel,
        "allowed",
        "mcp__db__status",
        json!({})
    )));
    let forbidden = call(&mut kernel, "forbidden", "mcp__db__drop", json!({}));
    assert_eq!(forbidden.unwrap()["error"]["code"], "operation.denied");
    // Nobody wrote a rule for this one, and that is a question, not a call
    assert_eq!(call(&mut kernel, "new", "mcp__db__new", json!({})), None);
    assert_eq!(question(&kernel).payload["tool"], "mcp__db__new");
}

#[test]
fn a_question_names_the_origin_and_the_whole_call() {
    let mut kernel = start(None, json!({"stance": "ask", "toolRules": rules("1")}));
    let arguments = json!({"sql": "select ".to_string() + &"x".repeat(5000)});
    assert_eq!(
        call(&mut kernel, "q", "mcp__db__query", arguments.clone()),
        None
    );
    let asked = question(&kernel).payload;
    assert_eq!(asked["origin"], json!({"server": "db", "tool": "query"}));
    assert!(asked["summary"]
        .as_str()
        .unwrap()
        .contains(&arguments.to_string()));
    let grant = json!([{"kind": "tool", "tool": "mcp__db__query", "fingerprint": "1"}]);
    assert_eq!(asked["grants"], grant);
    let refused = answer(&mut kernel, "q", false, "once").unwrap();
    assert_eq!(refused["error"]["code"], "operation.denied");
}

#[test]
fn once_is_once_and_a_conversation_is_this_version_of_this_tool() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("flow.jsonl");
    let config = |fingerprint: &str| json!({"stance": "ask", "toolRules": rules(fingerprint)});
    {
        let mut kernel = start(Some(&path), config("1"));
        assert_eq!(
            call(&mut kernel, "a", "mcp__db__query", json!({"n": 1})),
            None
        );
        assert!(ran(answer(&mut kernel, "a", true, "once")));
        assert_eq!(
            call(&mut kernel, "b", "mcp__db__query", json!({"n": 1})),
            None
        );
        assert!(ran(answer(&mut kernel, "b", true, "flow")));
        assert!(ran(call(
            &mut kernel,
            "c",
            "mcp__db__query",
            json!({"n": 2})
        )));
        // Another tool of the same server is another matter
        assert_eq!(
            call(&mut kernel, "d", "mcp__db__new", json!({"n": 2})),
            None
        );
        assert!(ran(answer(&mut kernel, "d", true, "flow")));
        assert!(ran(call(&mut kernel, "e", "mcp__db__new", json!({"n": 2}))));
        // One without a known version is allowed for the same call only
        assert_eq!(
            call(&mut kernel, "f", "mcp__db__new", json!({"n": 3})),
            None
        );
    }
    {
        let mut kernel = start(Some(&path), config("1"));
        assert!(ran(call(
            &mut kernel,
            "g",
            "mcp__db__query",
            json!({"n": 3})
        )));
    }
    // The server describes it differently now, and the person has confirmed that
    let mut kernel = start(Some(&path), config("2"));
    assert_eq!(
        call(&mut kernel, "h", "mcp__db__query", json!({"n": 3})),
        None
    );
}

#[test]
fn where_nobody_can_be_asked_only_a_rule_allows() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("flow.jsonl");
    {
        let config = json!({"stance": "ask", "toolRules": rules("1")});
        let mut kernel = start(Some(&path), config);
        call(&mut kernel, "a", "mcp__db__query", json!({}));
        assert!(ran(answer(&mut kernel, "a", true, "flow")));
    }
    let config = json!({"stance": "deny", "rulesOnly": true, "toolRules": rules("1")});
    let mut kernel = start(Some(&path), config);
    for tool in ["mcp__db__query", "mcp__db__new"] {
        let refused = call(&mut kernel, tool, tool, json!({})).unwrap();
        assert_eq!(refused["error"]["code"], "operation.denied", "{tool}");
    }
    assert!(ran(call(&mut kernel, "b", "mcp__db__status", json!({}))));
}

/// A rule that cannot be read must not leave tools without one.
#[test]
fn unclear_rules_stop_everything() {
    for rules in [
        json!("mcp__*"),
        json!([{"tool": "mcp__*"}]),
        json!([{"tool": "mcp__*", "decision": "maybe"}]),
        json!([{"tool": "mcp__*", "decision": "prompt", "finger": "1"}]),
        // Each of these would forbid nothing, or not what it seems to
        json!([{"tool": "", "decision": "forbidden"}]),
        json!([{"tool": "mcp__*__drop", "decision": "forbidden"}]),
        json!([{"tool": "mcp__db__drop ", "decision": "forbidden"}]),
        json!([{"tool": "mcp__**", "decision": "forbidden"}]),
        json!([{"tool": "Run", "decision": "forbidden"}]),
        json!([{"tool": "R*", "decision": "forbidden"}]),
        json!([{"tool": "*", "decision": "forbidden"}]),
    ] {
        let mut kernel = start(None, json!({"stance": "ask", "toolRules": rules}));
        let refused = call(&mut kernel, "a", "mcp__db__query", json!({})).unwrap();
        let message = refused["error"]["message"].as_str().unwrap();
        assert!(message.contains("toolRules"), "{rules}: {message}");
    }
}
