//! A conversation in a small assembly: the loop, the context gate and two
//! adapters are the real ones, the interface and the tools are not.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, Once};

use lattice_core::{
    anthropic_model, context_gate, core_events as ce, minimal_loop, AssemblyManifest, Component,
    ComponentInstance, ComponentManifest, Ctx, EventDraft, EventEnvelope, Factory, ForeignReaders,
    Kernel, KernelOptions, PortDecl, Wire,
};
use serde_json::{json, Value};

use super::Api;

const KEY: &str = "LATTICE_CLAUDE_API_TEST_KEY";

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

pub struct Setup<'a> {
    pub finish: Value,
    pub gate: Value,
    pub condenser_thinking: Value,
    pub tools: &'a [&'a str],
    pub ledger: Option<&'a Path>,
    pub foreign: ForeignReaders,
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

pub struct Chat {
    pub kernel: Kernel,
    notes: Arc<Mutex<Vec<String>>>,
}

pub fn start(api: &Api, setup: Setup) -> Chat {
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
               "model": "claude-synthetic", "thinking": thinking, "prompt": null, "maxTokens": most,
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
    pub fn say(&mut self, text: &str) -> Value {
        let reply = self.try_say(text);
        assert!(reply["error"].is_null(), "the turn failed: {reply}");
        assert_eq!(reply["cancelled"], false, "the turn was cut off: {reply}");
        reply
    }

    pub fn try_say(&mut self, text: &str) -> Value {
        let ui = self.kernel.injector("ui");
        ui.emit(
            "user",
            EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": text})),
        );
        self.kernel.run_until_quiescent().unwrap();
        let replies = self.recorded(ce::OUTPUT_REPLY);
        replies.last().expect("the turn ended").payload.clone()
    }

    pub fn dial(&mut self, payload: Value) {
        let ui = self.kernel.injector("ui");
        ui.emit("dial", EventDraft::new(ce::EXTERNAL_INPUT, &[], payload));
        self.kernel.run_until_quiescent().unwrap();
    }

    pub fn recorded(&self, kind: &str) -> Vec<EventEnvelope> {
        let events = self.kernel.log().replay(1).unwrap();
        events
            .into_iter()
            .filter(|event| event.event_type == kind)
            .collect()
    }

    pub fn notes(&self) -> Vec<String> {
        self.notes.lock().unwrap().clone()
    }
}
