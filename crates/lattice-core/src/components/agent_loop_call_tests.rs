//! Calls of a model that nobody can run as they are: without the name of a
//! tool, or with arguments of the wrong kind. Each ends once, the other calls
//! of the round run, and the model hears what was wrong.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::components::{minimal_loop, model_common, scripted_model};
use crate::contracts::core_events as ce;
use crate::*;
use serde_json::{json, Value};

/// Says what the person says, and hears nothing.
struct Person;
impl Component for Person {
    fn handle(&mut self, _: &str, _: &EventEnvelope, _: &mut Ctx) {}
}

/// Runs the tool `act`, and keeps what it was given.
struct Act(Arc<Mutex<Vec<Value>>>);
impl Component for Act {
    fn handle(&mut self, _: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        let arguments = event.payload["arguments"].clone();
        let result = match arguments.is_object() {
            true => json!({"call": event.payload["call"], "status": "ok", "result": "acted"}),
            false => json!({"call": event.payload["call"], "status": "error",
                "error": {"code": "act.arguments", "message": "not an object", "blame": "request"}}),
        };
        self.0.lock().unwrap().push(arguments);
        let outcome = EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[&event.id], result);
        ctx.emit("outcome", outcome);
    }
}

struct Turn {
    events: Vec<EventEnvelope>,
    acted: Vec<Value>,
}

/// One turn, in which the model makes these calls and then answers.
fn turn(calls: Value) -> Turn {
    let part = |name: &str, inputs, outputs| ComponentManifest {
        name: name.into(),
        entry: format!("builtin:{name}"),
        inputs,
        outputs,
        ..Default::default()
    };
    let person = part(
        "person",
        vec![],
        vec![
            PortDecl::new("user", &[ce::USER_MESSAGE]),
            PortDecl::new("interrupt", &[ce::INTERRUPTED]),
        ],
    );
    let mut act = part(
        "act",
        vec![PortDecl::new("execute", &[ce::TOOL_EXEC_STARTED])],
        vec![PortDecl::new("outcome", &[ce::TOOL_EXEC_COMPLETED])],
    );
    act.tools = vec![json!({"name": "act", "description": "", "parameters": {"type": "object"}})];
    let registry = [
        person,
        act,
        minimal_loop::manifest(),
        scripted_model::manifest(),
    ]
    .map(|manifest| (manifest.name.clone(), manifest))
    .into();
    let acted = Arc::new(Mutex::new(Vec::new()));
    let given = acted.clone();
    let mut factories: HashMap<String, Factory> = HashMap::new();
    factories.insert("person".into(), Box::new(|_| Box::new(Person)));
    factories.insert(
        "act".into(),
        Box::new(move |_| Box::new(Act(given.clone()))),
    );
    factories.insert(
        minimal_loop::NAME.into(),
        Box::new(|c| Box::new(minimal_loop::MinimalLoop::from_config(c))),
    );
    factories.insert(
        scripted_model::NAME.into(),
        Box::new(|c| Box::new(scripted_model::ScriptedModel::from_config(c))),
    );
    let script = json!({"script": [
        {"status": "ok", "toolCalls": calls}, {"status": "ok", "text": "done"}]});
    let instance = |name: &str, config| (name.to_string(), ComponentInstance::new(name, config));
    let assembly = AssemblyManifest {
        instances: [
            instance("person", None),
            instance("act", None),
            instance(minimal_loop::NAME, None),
            instance(scripted_model::NAME, Some(script)),
        ]
        .into(),
        wires: [
            ("person.user", "minimal-loop.input"),
            ("person.interrupt", "minimal-loop.faults"),
            ("minimal-loop.ask", "scripted-model.request"),
            ("scripted-model.result", "minimal-loop.model"),
            ("minimal-loop.run", "act.execute"),
            ("act.outcome", "minimal-loop.tools"),
        ]
        .map(|(from, to)| Wire::new(from, to))
        .into(),
    };
    let options = KernelOptions::default();
    let mut kernel = Kernel::start(&assembly, &registry, &mut factories, options).unwrap();
    let said = EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": "go"}));
    kernel.injector("person").emit("user", said);
    kernel.run_until_quiescent().unwrap();
    let events = kernel.log().replay(1).unwrap();
    kernel.shutdown();
    let acted = acted.lock().unwrap().clone();
    Turn { events, acted }
}

impl Turn {
    fn of(&self, kind: &str) -> Vec<&EventEnvelope> {
        let events = self.events.iter();
        events.filter(|event| event.event_type == kind).collect()
    }

    /// Whether the model was asked again, and answered. Nothing was refused.
    fn is_over(&self) -> bool {
        self.of(ce::ERROR).is_empty()
            && self.of(ce::OUTPUT_REPLY).len() == 1
            && self.of(ce::OUTPUT_REPLY)[0].payload["text"] == "done"
            && self.of(ce::TURN_COMPLETED).len() == 1
    }

    /// What the loop hands on about each call, in the order in which they end,
    /// in the words of the adapters.
    fn told(&self) -> Vec<String> {
        let ask = self.of(ce::MODEL_CALL_STARTED)[1];
        let parts = ask.payload["input"]["parts"].as_array().unwrap();
        let told = parts.iter().filter_map(|part| {
            let id = part["event"].as_str()?;
            let event = self.events.iter().find(|event| event.id == id)?;
            match event.event_type.as_str() {
                ce::INTERRUPTED => Some(model_common::interrupted_text(&event.payload)),
                ce::TOOL_EXEC_COMPLETED => Some(model_common::completion_text(&event.payload)),
                _ => None,
            }
        });
        told.collect()
    }
}

fn call(id: &str, tool: &str, arguments: Value) -> Value {
    json!({"id": id, "tool": tool, "arguments": arguments})
}

/// The good call that is in every round here, and its result.
fn good() -> Value {
    call("good", "act", json!({"x": 1}))
}
const ACTED: &str = "\"acted\"";

#[test]
fn a_deferred_call_that_does_not_say_what_to_run_is_explained_to_the_model() {
    let deferred = |arguments: Value| call("bad", DEFERRED_DISPATCHER, arguments);
    for bad in [
        deferred(json!({"name": "act", "arguments": {}})),
        deferred(json!({"tool": null, "arguments": {}})),
        deferred(json!({"tool": 5, "arguments": {}})),
        deferred(json!({"tool": {"name": "act"}, "arguments": {}})),
        deferred(json!({"tool": "", "arguments": {}})),
        deferred(json!({"tool": " ", "arguments": {}})),
        deferred(json!({"tool": "act", "arguments": 5})),
        deferred(json!({"tool": "act", "arguments": true})),
        deferred(json!({"tool": "act", "arguments": false})),
        deferred(json!({"tool": DEFERRED_DISPATCHER, "arguments": {"name": "act"}})),
        deferred(json!({})),
        deferred(json!(null)),
        deferred(json!(5)),
        deferred(json!("act")),
        json!({"id": "bad", "tool": DEFERRED_DISPATCHER}),
        json!({"tool": DEFERRED_DISPATCHER}),
    ] {
        let turn = turn(json!([bad, good()]));
        assert!(turn.is_over(), "{bad}: {:?}", turn.of(ce::ERROR));
        assert_eq!(turn.acted, [json!({"x": 1})], "{bad}");
        let told = turn.told();
        assert_eq!(told.len(), 2, "one ending for each call: {bad}: {told:?}");
        assert!(told.contains(&ACTED.to_string()), "{bad}: {told:?}");
        let wrong = told.iter().find(|told| *told != ACTED).unwrap();
        for needed in [
            "nothing was done",
            DEFERRED_DISPATCHER,
            "`tool`",
            "`arguments`",
        ] {
            assert!(wrong.contains(needed), "{bad}: {wrong}");
        }
    }
}

/// These reach a tool, which says itself what it needs.
#[test]
fn arguments_of_any_kind_reach_the_tool() {
    for (arguments, given) in [
        (json!(5), json!("5")),
        (json!(1.5), json!("1.5")),
        (json!(false), json!("false")),
        (json!("text"), json!("text")),
        (json!(["a"]), json!(["a"])),
        (json!(null), json!(null)),
    ] {
        let turn = turn(json!([call("bad", "act", arguments.clone()), good()]));
        assert!(turn.is_over(), "{arguments}: {:?}", turn.of(ce::ERROR));
        assert_eq!(turn.acted.len(), 2);
        assert!(turn.acted.contains(&given), "{arguments}: {:?}", turn.acted);
        assert!(turn.told().contains(&"not an object".to_string()));
    }
}

/// Text and nothing at all went through the dispatcher before, too.
#[test]
fn a_deferred_call_that_names_its_tool_goes_there() {
    for (inner, given) in [
        (
            json!({"tool": "act", "arguments": {"y": 2}}),
            json!({"y": 2}),
        ),
        (json!({"tool": "act", "arguments": "{}"}), json!("{}")),
        (json!({"tool": "act"}), json!(null)),
        (
            json!({"tool": DEFERRED_DISPATCHER,
                "arguments": {"tool": "act", "arguments": {"y": 3}}}),
            json!({"y": 3}),
        ),
    ] {
        let turn = turn(json!([
            call("deferred", DEFERRED_DISPATCHER, inner),
            good()
        ]));
        assert!(turn.is_over());
        assert!(turn.acted.contains(&given), "{:?}", turn.acted);
    }
}

#[test]
fn calls_that_share_an_id_or_have_none_all_end() {
    let nameless = |tool: &str| json!({"tool": tool, "arguments": {}});
    for calls in [
        [
            call("same", "nobody", json!({})),
            call("same", "nobody", json!({})),
        ],
        [
            call("same", "nobody", json!({})),
            call("same", "act", json!({})),
        ],
        [
            call("same", "act", json!({})),
            call("same", "nobody", json!({})),
        ],
        [
            call("same", "act", json!({})),
            call("same", "act", json!({})),
        ],
        [nameless("nobody"), nameless("nobody")],
        [nameless("nobody"), nameless("act")],
    ] {
        let calls = json!([calls[0], calls[1], good()]);
        let turn = turn(calls.clone());
        assert!(turn.is_over(), "{calls}");
        assert_eq!(turn.told().len(), 3, "{calls}");
    }
}
