//! A conversation of the product with experts, both with scripts for models.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lattice::components::{interface_permissions as ip, subagent};
use lattice::preset::{self, PresetConfig};
use lattice::session::Experts;
pub use lattice::subagent_host::Limits;
use lattice::subagent_host::{Running, SubagentHost};
use lattice::{
    core_events as ce, Component, Ctx, EventDraft, EventEnvelope, Kernel, KernelOptions, LogReader,
    Session, StreamHost, StreamTemplate,
};
use serde_json::{json, Value};

/// The answers of the conversation's model, whichever it runs with.
pub struct Script(Arc<Mutex<VecDeque<Value>>>);
impl Component for Script {
    fn handle(&mut self, port: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        if port == "request" {
            let next = self.0.lock().unwrap().pop_front();
            let answer = next.unwrap_or_else(|| json!({"status":"ok","text":"done"}));
            let answer = EventDraft::new(ce::MODEL_CALL_COMPLETED, &[&event.id], answer);
            ctx.emit("result", answer);
        }
    }
}

/// Runs the lines of its prompt, one in each round. `think` waits to be
/// stopped, and `!` in front keeps it at that line, whatever it is told.
#[derive(Default)]
pub struct Expert(usize);
impl Component for Expert {
    fn handle(&mut self, port: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        if port != "request" {
            return;
        }
        if event.payload.get("purpose").is_some() {
            // The first compaction takes until it is stopped.
            let answer = if std::fs::exists("compacting").unwrap() {
                let text = std::fs::read_to_string("summary").unwrap_or_default();
                json!({"status":"ok","stopReason":"stop","text":text})
            } else {
                std::fs::write("compacting", "").unwrap();
                let runtime = tokio::runtime::Builder::new_current_thread();
                let runtime = { runtime }.enable_all().build().unwrap();
                runtime.block_on(ctx.cancellation().cancelled());
                json!({"status":"cancelled"})
            };
            let answer = EventDraft::new(ce::MODEL_CALL_COMPLETED, &[&event.id], answer);
            ctx.emit("result", answer);
            return;
        }
        let said = ctx.log().replay(1).unwrap();
        let said: Vec<_> = said
            .iter()
            .filter(|e| e.event_type == ce::USER_MESSAGE && e.source == "ui")
            .map(|e| e.payload["text"].as_str().unwrap().to_owned())
            .collect();
        let line = said[0].lines().nth(self.0).map(str::to_owned);
        let told = said
            .iter()
            .any(|text| text.contains("Do not call any more tools"));
        let answer = match line {
            Some(line) if line.starts_with('!') => json!({"status":"ok","text":"still at it",
                "toolCalls":[{"id":"again","tool":"Run","arguments":{"command":line[1..]}}]}),
            _ if told => json!({"status":"ok","text":format!("did {} before", self.0)}),
            Some(line) if line == "nothing" => json!({"status":"ok","text":"all done"}),
            Some(line) if line == "think" => {
                self.0 += 1;
                let runtime = tokio::runtime::Builder::new_current_thread();
                let runtime = { runtime }.enable_all().build().unwrap();
                runtime.block_on(ctx.cancellation().cancelled());
                json!({"status":"cancelled"})
            }
            Some(line) => {
                self.0 += 1;
                // Enough to fill the window
                let used = if line.contains("full") { 1_000_000 } else { 10 };
                json!({"status":"ok","usage":{"input_tokens":used,"output_tokens":1},
                    "toolCalls":[{"id":format!("line-{}", self.0),
                    "tool":"Run","arguments":{"command":line}}]})
            }
            None => json!({"status":"ok","text":"all done"}),
        };
        let answer = EventDraft::new(ce::MODEL_CALL_COMPLETED, &[&event.id], answer);
        ctx.emit("result", answer);
    }
}

pub struct Chat {
    pub session: Option<Session>,
    pub reader: LogReader,
    pub root: PathBuf,
    pub script: Arc<Mutex<VecDeque<Value>>>,
    /// What each expert was made for
    pub made: Arc<Mutex<Vec<(String, Running)>>>,
}

impl Drop for Chat {
    fn drop(&mut self) {
        let _ = std::fs::write(self.root.join("go"), "");
        if let Some(session) = self.session.take() {
            session.shutdown();
        }
    }
}

pub fn limits() -> Limits {
    Limits {
        grace: Duration::from_secs(20),
        ..Limits::default()
    }
}

pub const KEY: &str = "LATTICE_TEST_KEY";

pub fn chat(limits: Limits) -> Chat {
    let root = std::env::current_dir().unwrap();
    std::env::set_var("LATTICE_SCRIPTED", "1");
    std::env::set_var(KEY, "a key for nothing");
    let entry = |rungs: Value| {
        json!({"adapter":"scripted","model":"m","baseUrl":"","apiKeyEnv":KEY,
            "profile":{"effort":{"rungs":rungs}}})
    };
    let mut models = json!({"models":{"first":entry(json!(["low","high"])),
        "second":entry(json!(["low"])),"keyless":entry(json!([]))}});
    models["models"]["second"]["model"] = json!("n");
    models["models"]["keyless"]["adapter"] = json!("openai");
    models["models"]["keyless"]["baseUrl"] = json!("https://unused.invalid");
    models["models"]["keyless"]["apiKeyEnv"] = json!("LATTICE_TEST_NO_KEY");
    std::fs::create_dir_all(root.join(".lattice")).unwrap();
    std::fs::write(root.join(".lattice/models.json"), models.to_string()).unwrap();

    let mut cfg = PresetConfig::from_env();
    cfg.workspace = Some(root.to_str().unwrap().into());
    let script: Arc<Mutex<VecDeque<Value>>> = Arc::default();
    let made: Arc<Mutex<Vec<(String, Running)>>> = Arc::default();
    let (records, recipe) = (made.clone(), preset::expert_recipe(&cfg));
    let children = root.clone();
    let experts = Experts {
        streams: Box::new(move || {
            StreamHost::new(Default::default())
                .with_ledger_path(move |s| Some(children.join(format!("{s}.jsonl"))))
        }),
        host: Box::new(move || {
            let recipe = Box::new(move |name: &str, running: &Running| {
                if name == "researcher" && std::fs::exists("researchers-break-the-host").unwrap() {
                    panic!("a test wants to know what comes of this");
                }
                let record = (name.to_string(), running.clone());
                records.lock().unwrap().push(record);
                let mut template: StreamTemplate = recipe(name, running)?;
                // A few rounds are enough to have something to compact.
                let gate = template.assembly.instances.get_mut("ctx").unwrap();
                let config = gate.config.as_mut().unwrap();
                config["keepRecentParts"] = json!(3);
                config["minCondense"] = json!(3);
                config["condense"] = json!(true);
                config["profile"] = json!({"contextWindow":64_000});
                let model = |_: Option<&Value>| -> Box<dyn Component> { Box::<Expert>::default() };
                let factories = &mut template.factories;
                factories.insert("scripted-model".into(), Box::new(model));
                Ok(template)
            });
            SubagentHost::new()
                .with_limits(limits)
                .with_recipe(Some(recipe))
        }),
    };
    let (ledger, answers) = (root.join("main.jsonl"), script.clone());
    let session = Session::spawn_with_experts("ui", None, Some(experts), move |_| {
        let (registry, mut factories, mut assembly) = preset::standard(&cfg).unwrap();
        let first = lattice::models::load().remove(0);
        assert_eq!(first.id, "first");
        let model = assembly.instances.get_mut("model").unwrap();
        model.config = Some(preset::main_model_config(&first, Some(&json!("high"))));
        let main =
            move |_: Option<&Value>| -> Box<dyn Component> { Box::new(Script(answers.clone())) };
        factories.insert("scripted-model".into(), Box::new(main));
        let options = KernelOptions {
            stream: Some("main".into()),
            log_file: Some(ledger),
            ..Default::default()
        };
        let mut kernel = Kernel::start(&assembly, &registry, &mut factories, options)?;
        kernel.adopt_factories(factories);
        Ok(kernel)
    })
    .unwrap();
    let chat = Chat {
        reader: session.log_reader(),
        session: Some(session),
        root,
        script,
        made,
    };
    chat.until("the interface", |e| {
        e.event_type == ip::STATE && e.payload["action"] == "open"
    });
    chat
}

impl Chat {
    pub fn session(&self) -> &Session {
        self.session.as_ref().unwrap()
    }

    pub fn all(&self, matches: impl Fn(&EventEnvelope) -> bool) -> Vec<EventEnvelope> {
        let events = self.reader.replay(1).unwrap().into_iter();
        events.filter(|e| matches(e)).collect()
    }

    pub fn until(&self, what: &str, matches: impl Fn(&EventEnvelope) -> bool) -> EventEnvelope {
        let deadline = Instant::now() + Duration::from_secs(40);
        loop {
            if let Some(event) = self.all(&matches).into_iter().next() {
                return event;
            }
            if Instant::now() > deadline {
                let seen = self.all(|_| true);
                let seen: Vec<_> = seen
                    .iter()
                    .map(|e| format!("{} {} {}", e.seq, e.event_type, e.payload))
                    .collect();
                panic!("no {what}:\n{}", seen.join("\n"));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Have the model send experts, in one round.
    pub fn send(&self, calls: &[Value]) {
        let answer = json!({"status":"ok","toolCalls":calls});
        self.script.lock().unwrap().push_back(answer);
        self.session().send_text("go");
    }

    pub fn outcome(&self, call: &str) -> Value {
        let ended = |e: &EventEnvelope| {
            e.event_type == ce::TOOL_EXEC_COMPLETED && e.payload["call"] == call
        };
        self.until(call, ended).payload
    }

    pub fn wake(&self, job: u64) -> Value {
        let woken = |e: &EventEnvelope| {
            e.event_type == ce::WAKE && e.payload["source"] == format!("expert:{job}")
        };
        self.until("report", woken).payload["body"].clone()
    }

    pub fn began(&self, job: u64) -> bool {
        self.root.join(format!("main-sub-{job}.jsonl")).exists()
    }

    pub fn until_began(&self, job: u64) {
        let deadline = Instant::now() + Duration::from_secs(40);
        while !self.began(job) {
            assert!(Instant::now() < deadline, "expert {job} does not begin");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn permission(&self) {
        self.session().set_permission(true).unwrap();
        self.until("permission", |e| {
            e.event_type == ip::STATE && e.payload["action"] == "set"
        });
    }

    pub fn made(&self) -> Vec<(String, String, Option<Value>)> {
        let made = self.made.lock().unwrap();
        let short = |(name, (entry, effort)): &(String, Running)| {
            (name.clone(), entry.id.clone(), effort.clone())
        };
        made.iter().map(short).collect()
    }
}

pub fn expert(id: &str, prompt: &str, background: bool) -> Value {
    json!({"id":id,"tool":subagent::ASK,"arguments":{
        "expert":"worker","prompt":prompt,"background":background}})
}

pub fn with_model(mut call: Value, model: &str) -> Value {
    call["arguments"]["model"] = json!(model);
    call
}

pub const WAIT: &str = "while [ ! -e go ]; do sleep 0.02; done";

#[macro_export]
macro_rules! isolated {
    () => {
        if own_home::ran_in_own_home() {
            return;
        }
        std::env::set_current_dir(std::env::var_os("HOME").unwrap()).unwrap();
    };
}
