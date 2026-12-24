//! Commands of experts, judged by the gate of the conversation that sent them.
//! The assemblies are the ones of the product; only the models are scripts.

#[path = "common/own_home.rs"]
mod own_home;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use lattice::components::{interface_permissions as ip, operation_policy as op};
use lattice::preset::{self, PresetConfig, EXPERTS};
use lattice::{
    core_events as ce, AssemblyManifest, Component, Ctx, EventDraft, EventEnvelope, EventLog,
    Kernel, KernelOptions, LogReader, PortDecl, Session, StreamHost, StreamTemplate,
};
use serde_json::{json, Value};

const ASKED: &str = "subagent.permission_requested";

/// Runs the lines of its prompt as commands, one in each round, and then says
/// what came of them.
#[derive(Default)]
struct Obedient {
    lines: Vec<String>,
    seen: bool,
}

impl Component for Obedient {
    fn handle(&mut self, port: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        if port != "request" {
            return;
        }
        let events = ctx.log().replay(1).unwrap();
        if !std::mem::replace(&mut self.seen, true) {
            let prompt = events.iter().find(|e| e.event_type == ce::USER_MESSAGE);
            let text = prompt.unwrap().payload["text"].as_str().unwrap().to_owned();
            self.lines = text.lines().rev().map(str::to_owned).collect();
        }
        let answer = match self.lines.pop() {
            Some(line) => json!({"status":"ok","toolCalls":[{
                "id":format!("line-{}", self.lines.len()),"tool":"Run","arguments":{"command":line}}]}),
            None => {
                let results: Vec<_> = events
                    .iter()
                    .filter(|e| e.event_type == ce::TOOL_EXEC_COMPLETED)
                    .map(|e| e.payload.to_string())
                    .collect();
                json!({"status":"ok","text":results.join("\n")})
            }
        };
        ctx.emit(
            "result",
            EventDraft::new(ce::MODEL_CALL_COMPLETED, &[&event.id], answer),
        );
    }
}

fn config(root: &Path, script: Value) -> PresetConfig {
    PresetConfig {
        adapter: "scripted".into(),
        model: "scripted".into(),
        base_url: String::new(),
        key_env: String::new(),
        workspace: Some(root.to_str().unwrap().into()),
        context_window: 64_000,
        usage_input_field: "input_tokens".into(),
        profile: None,
        entry_id: None,
        catalog_problems: vec![],
        system: "test".into(),
        scripted: Some(json!({ "script": script })),
        thinking: None,
        overlay: None,
        assembly: None,
        mcp: None,
    }
}

struct Chat {
    session: Option<Session>,
    root: PathBuf,
    reader: LogReader,
}

impl Drop for Chat {
    fn drop(&mut self) {
        // Whatever a failed test left waiting may go on.
        for name in ["go", "stop"] {
            let _ = std::fs::write(self.root.join(name), "");
        }
        if let Some(session) = self.session.take() {
            session.shutdown();
        }
    }
}

fn chat(root: &Path, script: Value) -> Chat {
    chat_with(root, script, |_| {})
}

fn chat_with(
    root: &Path,
    script: Value,
    change: impl FnOnce(&mut AssemblyManifest) + Send + 'static,
) -> Chat {
    let ledger = root.join("main.jsonl");
    open(root, ledger, script, |parts| change(&mut parts.2))
}

type Parts = preset::StandardAssembly;

fn open(
    root: &Path,
    ledger: PathBuf,
    script: Value,
    change: impl FnOnce(&mut Parts) + Send + 'static,
) -> Chat {
    std::env::set_current_dir(root).unwrap();
    let cfg = config(root, script);
    let expert_cfg = cfg.clone();
    let children = root.to_path_buf();
    let experts: Box<dyn FnOnce() -> StreamHost + Send> = Box::new(move || {
        let templates = EXPERTS
            .iter()
            .map(|expert| {
                let (registry, mut factories, assembly) =
                    preset::expert_assembly(&expert_cfg, expert).unwrap();
                factories.insert(
                    "scripted-model".into(),
                    Box::new(|_| Box::new(Obedient::default())),
                );
                (
                    expert.name.to_string(),
                    StreamTemplate {
                        registry,
                        factories,
                        assembly,
                    },
                )
            })
            .collect::<HashMap<_, _>>();
        StreamHost::new(templates)
            .with_ledger_path(move |stream| Some(children.join(format!("{stream}.jsonl"))))
    });
    let session =
        Session::spawn_with_subagents("ui", None, Some((String::new(), experts)), move |_| {
            let mut parts = preset::standard(&cfg).unwrap();
            change(&mut parts);
            let (registry, mut factories, assembly) = parts;
            Kernel::start(
                &assembly,
                &registry,
                &mut factories,
                KernelOptions {
                    stream: EventLog::stream_of(&ledger).or(Some("main".into())),
                    log_file: Some(ledger),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let chat = Chat {
        reader: session.log_reader(),
        session: Some(session),
        root: root.to_path_buf(),
    };
    chat.until("the interface", |e| {
        e.event_type == ip::STATE && e.payload["action"] == "open"
    });
    chat
}

impl Chat {
    fn session(&self) -> &Session {
        self.session.as_ref().unwrap()
    }

    fn events(&self) -> Vec<EventEnvelope> {
        self.reader.replay(1).unwrap()
    }

    fn all(&self, matches: impl Fn(&EventEnvelope) -> bool) -> Vec<EventEnvelope> {
        self.events().into_iter().filter(|e| matches(e)).collect()
    }

    fn count(&self, kind: &str) -> usize {
        self.all(|e| e.event_type == kind).len()
    }

    /// The first `n` events like this, once there are as many.
    fn wait(
        &self,
        what: &str,
        n: usize,
        matches: impl Fn(&EventEnvelope) -> bool,
    ) -> Vec<EventEnvelope> {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let found = self.all(&matches);
            if found.len() >= n {
                return found;
            }
            if Instant::now() > deadline {
                let seen: Vec<_> = self
                    .events()
                    .iter()
                    .map(|e| format!("{} {}: {} {:?}", e.seq, e.event_type, e.payload, e.reason))
                    .collect();
                panic!("no {what} ({n}):\n{}", seen.join("\n"));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn until(&self, what: &str, matches: impl Fn(&EventEnvelope) -> bool) -> EventEnvelope {
        self.wait(what, 1, matches).remove(0)
    }

    fn questions(&self, n: usize) -> Vec<EventEnvelope> {
        self.wait("question", n, |e| e.event_type == op::AUTH_REQUESTED)
    }

    /// How the question about this command of an expert ended.
    fn decided(&self, question: &EventEnvelope) -> EventEnvelope {
        let held = question.payload["held"].clone();
        self.until("decision", |e| {
            e.event_type == op::DECISION && e.payload["held"] == held
        })
    }

    fn permission(&self, enabled: bool) {
        let before = self.count(ip::STATE);
        self.session().set_permission(enabled).unwrap();
        let states = self.wait("switch", before + 1, |e| e.event_type == ip::STATE);
        assert_eq!(states[before].payload["accepted"], true);
    }

    /// What this expert said at last.
    fn report(&self, job: u64) -> String {
        let wake = self.until("report", |e| {
            e.event_type == ce::WAKE && e.payload["source"] == format!("expert:{job}")
        });
        wake.payload["body"]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    fn expert(&self, job: u64) -> Vec<EventEnvelope> {
        ledger(&self.root.join(format!("main-sub-{job}.jsonl")))
    }

    fn marks(&self) -> String {
        std::fs::read_to_string(self.root.join("marks")).unwrap_or_default()
    }

    fn until_marks(&self, marks: &str) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while self.marks() != marks {
            assert!(
                Instant::now() < deadline,
                "{:?}, not {marks:?}",
                self.marks()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn close(mut self) {
        self.session.take().unwrap().shutdown();
    }
}

fn ledger(path: &Path) -> Vec<EventEnvelope> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn send(id: &str, commands: &[&str], background: bool) -> Value {
    json!({"id":id,"tool":"AskExpert","arguments":{
        "expert":"worker","prompt":commands.join("\n"),"background":background}})
}

fn calls(calls: &[Value]) -> Value {
    json!({"status":"ok","toolCalls":calls})
}

fn says(text: &str) -> Value {
    json!({"status":"ok","text":text})
}

/// Leaves a mark each time it runs.
fn mark(name: &str) -> String {
    format!("printf '{name} ' >> marks")
}

const WAIT_FOR_GO: &str = "while [ ! -e go ]; do sleep 0.02; done";
const WAIT_FOR_STOP: &str = "while [ ! -e stop ]; do sleep 0.02; done";

macro_rules! isolated {
    () => {
        if own_home::ran_in_own_home() {
            return;
        }
    };
}

#[test]
fn an_allowed_command_runs_once_and_only_in_the_expert() {
    isolated!();
    let dir = tempfile::tempdir().unwrap();
    let chat = chat(
        dir.path(),
        json!([calls(&[send("t", &[&mark("one")], false)]), says("done")]),
    );
    chat.session().send_text("go");
    let question = chat.questions(1).remove(0);
    assert_eq!(chat.marks(), "", "nothing runs before the answer");
    let asked = chat.until("relayed question", |e| e.event_type == ASKED);
    assert_eq!(question.payload["held"], asked.id);
    assert_eq!(asked.payload["expert"], "worker");
    assert_eq!(asked.payload["job"], 1);
    assert_eq!(asked.payload["arguments"], json!({"command":mark("one")}));
    let origin = asked.origin.clone().expect("where the expert asked");
    assert_eq!(origin.stream, "main-sub-1");
    assert!(chat
        .expert(1)
        .iter()
        .any(|e| e.id == origin.event && e.event_type == op::AUTH_REQUESTED));

    chat.session().authorize_once(&question.id).unwrap();
    chat.until("end of the turn", |e| e.event_type == ce::TURN_COMPLETED);
    assert_eq!(chat.marks(), "one ");
    assert_eq!(chat.decided(&question).payload["verdict"], "granted");
    assert_eq!(chat.count(op::DECISION), 1);
    assert!(
        chat.all(|e| e.event_type == ce::TOOL_EXEC_STARTED && e.payload["tool"] == "Run")
            .is_empty(),
        "the conversation would run it a second time"
    );
    let decided = chat.decided(&question);
    let answer = chat
        .expert(1)
        .into_iter()
        .find(|e| e.event_type == ce::EXTERNAL_INPUT)
        .unwrap();
    assert_eq!(answer.origin.unwrap().event, decided.id);
    assert_eq!(
        answer.payload["scope"], "once",
        "nothing lasting stays there"
    );
    assert!(chat.session().flow_grants().unwrap().grants.is_empty());
}

#[test]
fn a_refusal_reaches_the_expert_as_one_of_the_user() {
    isolated!();
    let dir = tempfile::tempdir().unwrap();
    let chat = chat(
        dir.path(),
        json!([calls(&[send("t", &[&mark("one")], true)]), says("sent")]),
    );
    chat.session().send_text("go");
    let question = chat.questions(1).remove(0);
    chat.session().authorize(&question.id, false);
    let report = chat.report(1);
    assert!(
        report.contains("The user refused this operation"),
        "{report}"
    );
    assert_eq!(chat.decided(&question).payload["verdict"], "denied");
    assert_eq!(chat.count(op::DECISION), 1);
    assert_eq!(chat.marks(), "");
}

#[test]
fn live_permission_holds_for_an_expert_until_it_is_turned_off() {
    isolated!();
    let dir = tempfile::tempdir().unwrap();
    let chat = chat(
        dir.path(),
        json!([
            calls(&[send("t", &[&mark("one"), WAIT_FOR_GO, &mark("two")], true)]),
            says("sent")
        ]),
    );
    chat.permission(true);
    chat.session().send_text("go");
    chat.until_marks("one ");
    chat.wait("command", 2, |e| e.event_type == ASKED);
    assert_eq!(chat.count(op::AUTH_REQUESTED), 0);
    // The command that waits was allowed and goes on; the next one is asked about.
    chat.permission(false);
    std::fs::write(dir.path().join("go"), "").unwrap();
    let question = chat.questions(1).remove(0);
    assert_eq!(chat.marks(), "one ");
    chat.session().authorize_once(&question.id).unwrap();
    chat.report(1);
    assert_eq!(chat.marks(), "one two ");
}

#[test]
fn what_is_allowed_for_the_conversation_covers_every_expert_until_it_is_revoked() {
    isolated!();
    let dir = tempfile::tempdir().unwrap();
    let command = mark("x");
    let one = || send("t", &[&command], true);
    let mut first = [one(), one()];
    first[1]["id"] = json!("u");
    let own = json!({"id":"own","tool":"Run","arguments":{"command":command}});
    let chat = chat(
        dir.path(),
        json!([
            calls(&first),
            says("sent"),
            says("both are back"),
            calls(&[own]),
            says("mine"),
            calls(&[one()]),
            says("sent again")
        ]),
    );
    chat.session().send_text("go");
    let questions = chat.questions(2);
    chat.session().authorize_flow(&questions[1].id).unwrap();
    for question in &questions {
        assert_eq!(chat.decided(question).payload["verdict"], "granted");
    }
    chat.report(1);
    chat.report(2);
    assert_eq!(chat.marks(), "x x ");
    chat.wait("quiet", 2, |e| e.event_type == ce::TURN_COMPLETED);

    chat.session().send_text("run it yourself");
    chat.wait("end", 3, |e| e.event_type == ce::TURN_COMPLETED);
    assert_eq!(chat.marks(), "x x x ");
    assert_eq!(chat.count(op::AUTH_REQUESTED), 2, "it counts for both");

    let grants = chat.session().flow_grants().unwrap().grants;
    let grant = grants.keys().next().unwrap().clone();
    chat.session().revoke_grant(grant).unwrap();
    chat.until("revocation", |e| {
        e.event_type == op::STATE && e.payload["grants"] == json!({}) && !e.causes.is_empty()
    });
    chat.session().send_text("once more");
    chat.questions(3);
    assert_eq!(chat.marks(), "x x x ");
}

#[test]
fn a_rule_of_the_conversation_forbids_an_expert_what_it_forbids() {
    isolated!();
    let dir = tempfile::tempdir().unwrap();
    let chat = chat_with(
        dir.path(),
        json!([
            calls(&[send("t", &["touch marks", "echo fine"], true)]),
            says("sent")
        ]),
        |assembly| {
            assembly.instances.get_mut("operations").unwrap().config = Some(json!({
                "stance":"ask","rules":[
                    {"pattern":["touch"],"decision":"forbidden"},
                    {"pattern":["echo"],"decision":"allow"}]}));
        },
    );
    chat.permission(true);
    chat.session().send_text("go");
    let report = chat.report(1);
    assert!(report.contains("forbids this operation"), "{report}");
    assert!(report.contains("fine"), "{report}");
    assert!(!dir.path().join("marks").exists());
    assert_eq!(chat.count(op::AUTH_REQUESTED), 0);
}

fn nobody_to_ask(change: impl FnOnce(&mut AssemblyManifest) + Send + 'static) {
    let dir = tempfile::tempdir().unwrap();
    let chat = chat_with(
        dir.path(),
        json!([calls(&[send("t", &[&mark("one")], true)]), says("sent")]),
        change,
    );
    chat.session().send_text("go");
    let report = chat.report(1);
    assert!(report.contains("Nobody can be asked here"), "{report}");
    assert!(!report.contains("user"), "no person decided this: {report}");
    assert_eq!(chat.marks(), "");
    assert_eq!(chat.count(op::AUTH_REQUESTED), 0);
}

#[test]
fn where_the_conversation_asks_nobody_the_command_is_refused() {
    isolated!();
    nobody_to_ask(|assembly| {
        assembly.instances.get_mut("operations").unwrap().config = Some(json!({"stance":"deny"}));
    });
}

#[test]
fn where_no_wire_leads_to_a_gate_the_command_is_refused() {
    isolated!();
    nobody_to_ask(|assembly| {
        let before = assembly.wires.len();
        assembly.wires.retain(|w| w.from != "subagent.permission");
        assert_eq!(assembly.wires.len(), before - 1);
    });
}

/// Another component on the way of the questions does not take the place of the
/// gate, whether it comes first or is alone.
#[test]
fn only_a_gate_can_be_asked() {
    isolated!();
    let listens = |parts: &mut Parts| {
        let mut manifest = parts.0["silent-ui"].clone();
        manifest.name = "listener".into();
        manifest.implements.clear();
        manifest.outputs.clear();
        manifest.events.clear();
        manifest.inputs = vec![PortDecl::new("in", &["*"])];
        parts.0.insert("listener".into(), manifest);
        parts
            .1
            .insert("listener".into(), Box::new(|_| Box::new(Listener)));
        parts.2.instances.insert(
            "listener".into(),
            lattice::ComponentInstance::new("listener", None),
        );
        let wire = lattice::Wire::new("subagent.permission", "listener.in");
        parts.2.wires.insert(0, wire);
    };
    let script = || json!([calls(&[send("t", &[&mark("one")], true)]), says("sent")]);
    let dir = tempfile::tempdir().unwrap();
    let both = open(dir.path(), dir.path().join("main.jsonl"), script(), listens);
    both.session().send_text("go");
    let question = both.questions(1).remove(0);
    both.session().authorize_once(&question.id).unwrap();
    both.report(1);
    assert_eq!(both.marks(), "one ");
    both.close();

    let dir = tempfile::tempdir().unwrap();
    let ledger = dir.path().join("main.jsonl");
    let alone = open(dir.path(), ledger, script(), move |parts| {
        listens(parts);
        let gate = "operations.experts";
        parts.2.wires.retain(|wire| wire.to != gate);
    });
    alone.session().send_text("go");
    let report = alone.report(1);
    assert!(report.contains("Nobody can be asked here"), "{report}");
}

struct Listener;
impl Component for Listener {
    fn handle(&mut self, _: &str, _: &EventEnvelope, _: &mut Ctx) {}
}

/// The gate until somebody answers it, and then a component that is broken.
struct Fragile(op::OperationPolicy);
impl Component for Fragile {
    fn restore(&mut self, ctx: &mut Ctx) {
        self.0.restore(ctx);
    }
    fn handle(&mut self, port: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        if port == "answer" && event.payload["channel"] == op::ANSWER_CHANNEL {
            ctx.fail("answer", "broken", &[]);
            return;
        }
        self.0.handle(port, event, ctx);
    }
}

#[test]
fn an_expert_does_not_wait_for_a_gate_that_is_gone() {
    isolated!();
    let dir = tempfile::tempdir().unwrap();
    let ledger = dir.path().join("main.jsonl");
    let script = json!([
        calls(&[send("t", &[&mark("one"), &mark("two")], true)]),
        says("sent")
    ]);
    let chat = open(dir.path(), ledger, script, |parts| {
        let fragile = |config: Option<&Value>| -> Box<dyn Component> {
            Box::new(Fragile(op::OperationPolicy::from_config(config)))
        };
        parts.1.insert(op::NAME.into(), Box::new(fragile));
    });
    chat.session().send_text("go");
    let question = chat.questions(1).remove(0);
    chat.session().authorize_once(&question.id).unwrap();
    // Both the open question and the next one.
    let report = chat.report(1);
    assert_eq!(
        report.matches("Nobody can be asked here").count(),
        2,
        "{report}"
    );
    assert_eq!(chat.marks(), "");
}

fn ends_of(chat: &Chat, call: &str) -> Vec<EventEnvelope> {
    let events = chat.events();
    let started: Vec<_> = events
        .iter()
        .filter(|e| e.event_type == ce::TOOL_EXEC_STARTED && e.payload["call"] == call)
        .map(|e| e.id.clone())
        .collect();
    events
        .into_iter()
        .filter(|e| started.iter().any(|id| ce::ends_call(e, id)))
        .collect()
}

/// The expert's own record says that it is over.
fn until_stopped(chat: &Chat, job: u64) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !chat
        .expert(job)
        .iter()
        .any(|e| e.event_type == ce::INTERRUPTED && e.payload["scope"] == "stream")
    {
        assert!(Instant::now() < deadline, "expert {job} goes on");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn esc_ends_the_expert_that_is_waited_for_and_its_question_once() {
    isolated!();
    let dir = tempfile::tempdir().unwrap();
    let chat = chat(
        dir.path(),
        json!([
            calls(&[send("t", &[&mark("one")], false)]),
            says("it was stopped")
        ]),
    );
    chat.session().send_text("go");
    let question = chat.questions(1).remove(0);
    chat.session().interrupt();
    chat.until("end of the turn", |e| e.event_type == ce::TURN_COMPLETED);
    assert_eq!(chat.decided(&question).payload["verdict"], "cancelled");
    chat.session().authorize_once(&question.id).unwrap();
    until_stopped(&chat, 1);
    let events = {
        let path = dir.path().join("main.jsonl");
        chat.close();
        ledger(&path)
    };
    let of = |kind: &str| events.iter().filter(|e| e.event_type == kind).count();
    assert_eq!(of(op::DECISION), 1);
    let started = events
        .iter()
        .rfind(|e| e.event_type == ce::TOOL_EXEC_STARTED)
        .unwrap();
    let ends: Vec<_> = events
        .iter()
        .filter(|e| ce::ends_call(e, &started.id))
        .collect();
    assert_eq!(ends.len(), 1, "{ends:?}");
    assert_eq!(ends[0].payload["status"], "cancelled");
    assert!(!dir.path().join("marks").exists());
}

#[test]
fn esc_does_not_wait_for_what_the_expert_is_doing() {
    isolated!();
    let dir = tempfile::tempdir().unwrap();
    let chat = chat(
        dir.path(),
        json!([
            calls(&[send(
                "t",
                &[&mark("began"), WAIT_FOR_GO, &mark("on")],
                false
            )]),
            says("it was stopped")
        ]),
    );
    chat.permission(true);
    chat.session().send_text("go");
    chat.until_marks("began ");
    chat.wait("second command", 2, |e| e.event_type == ASKED);
    chat.session().interrupt();
    chat.until("end of the turn", |e| e.event_type == ce::TURN_COMPLETED);
    let ends = ends_of(&chat, "t");
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0].payload["status"], "cancelled");
    until_stopped(&chat, 1);
    std::fs::write(dir.path().join("go"), "").unwrap();
    chat.session().send_text("next");
    chat.wait("next turn", 2, |e| e.event_type == ce::TURN_COMPLETED);
    assert_eq!(ends_of(&chat, "t").len(), 1);
    assert_eq!(chat.marks(), "began ");
}

#[test]
fn esc_leaves_an_expert_in_the_background_and_its_question() {
    isolated!();
    let dir = tempfile::tempdir().unwrap();
    let own = json!({"id":"own","tool":"Run","arguments":{"command":"sleep 60"}});
    let chat = chat_with(
        dir.path(),
        json!([
            calls(&[send("t", &[&mark("one")], true)]),
            says("sent"),
            calls(&[own]),
            says("back")
        ]),
        |assembly| {
            assembly.instances.get_mut("operations").unwrap().config = Some(json!({
                "stance":"ask","rules":[{"pattern":["sleep"],"decision":"allow"}]}));
        },
    );
    chat.session().send_text("go");
    let question = chat.questions(1).remove(0);
    chat.session().send_text("something else");
    chat.until("own command", |e| {
        e.event_type == lattice::components::shell_tools::COMMAND_STARTED
    });
    chat.session().interrupt();
    chat.wait("end of the turn", 2, |e| e.event_type == ce::TURN_COMPLETED);
    let decided =
        chat.all(|e| e.event_type == op::DECISION && e.payload["held"] == question.payload["held"]);
    assert!(decided.is_empty(), "the card stays: {decided:?}");
    assert_eq!(ends_of(&chat, "own").len(), 1);
    chat.session().authorize_once(&question.id).unwrap();
    let report = chat.report(1);
    assert!(report.contains("\"status\":\"ok\""), "{report}");
    assert_eq!(chat.marks(), "one ");
}

/// Two experts ask at once; only the one that is waited for ends.
#[test]
fn esc_tells_the_experts_apart() {
    isolated!();
    let dir = tempfile::tempdir().unwrap();
    let chat = chat(
        dir.path(),
        json!([
            calls(&[
                send("back", &[&mark("back")], true),
                send("front", &[&mark("front")], false)
            ]),
            says("one was stopped")
        ]),
    );
    chat.session().send_text("go");
    let questions = chat.questions(2);
    chat.session().interrupt();
    let ended = chat.until("decision", |e| e.event_type == op::DECISION);
    assert_eq!(ended.payload["verdict"], "cancelled");
    let of = |question: &EventEnvelope| {
        let held = question.payload["held"].as_str().unwrap().to_owned();
        chat.until("relayed question", |e| e.id == held).payload["job"].clone()
    };
    let (front, back): (Vec<_>, Vec<_>) = questions
        .iter()
        .partition(|q| q.payload["held"] == ended.payload["held"]);
    assert_eq!((of(front[0]), of(back[0])), (json!(2), json!(1)));
    let stopped = &ends_of(&chat, "front")[0].payload["result"];
    assert_eq!(stopped["cancellation"]["dispatchStopped"], false);
    chat.session().authorize_once(&back[0].id).unwrap();
    chat.report(1);
    assert_eq!(chat.marks(), "back ");
    assert_eq!(chat.count(op::DECISION), 2);
}

/// The two are independent, but an interruption is for all that is waited for.
#[test]
fn esc_stops_a_command_and_the_expert_that_runs_beside_it() {
    isolated!();
    let dir = tempfile::tempdir().unwrap();
    let own = json!({"id":"own","tool":"Run","arguments":{"command":format!("{}; {WAIT_FOR_STOP}", mark("own"))}});
    let chat = chat(
        dir.path(),
        json!([
            calls(&[own, send("t", &[WAIT_FOR_GO, &mark("one")], false)]),
            says("both were stopped")
        ]),
    );
    chat.permission(true);
    chat.session().send_text("go");
    chat.until_marks("own ");
    chat.until("command of the expert", |e| e.event_type == ASKED);
    chat.session().interrupt();
    chat.until("end of the turn", |e| e.event_type == ce::TURN_COMPLETED);
    for call in ["own", "t"] {
        let ends = ends_of(&chat, call);
        assert_eq!(ends.len(), 1, "{call}");
        assert_eq!(ends[0].payload["status"], "cancelled", "{call}");
    }
    until_stopped(&chat, 1);
    std::fs::write(dir.path().join("go"), "").unwrap();
    assert_eq!(chat.marks(), "own ");
}

#[test]
fn cancelling_an_expert_takes_its_question_away() {
    isolated!();
    let dir = tempfile::tempdir().unwrap();
    let cancel =
        json!({"id":"c","tool":"CancelExpert","arguments":{"job":1,"reason":"not needed"}});
    let chat = chat(
        dir.path(),
        json!([
            calls(&[send("t", &[&mark("one")], true)]),
            says("sent"),
            calls(&[cancel]),
            says("cancelled")
        ]),
    );
    chat.session().send_text("go");
    let question = chat.questions(1).remove(0);
    chat.session().send_text("stop it");
    assert_eq!(chat.decided(&question).payload["verdict"], "cancelled");
    chat.report(1);
    chat.session().authorize_once(&question.id).unwrap();
    chat.permission(true);
    assert_eq!(chat.count(op::DECISION), 1);
    assert_eq!(chat.marks(), "");
}

#[test]
fn an_expert_is_answered_while_the_conversation_runs_a_command() {
    isolated!();
    let dir = tempfile::tempdir().unwrap();
    let own = json!({"id":"own","tool":"Run","arguments":{"command":format!("{}; {WAIT_FOR_STOP}", mark("own"))}});
    let chat = chat(
        dir.path(),
        json!([
            calls(&[send("t", &[WAIT_FOR_GO, &mark("one")], true)]),
            says("sent"),
            calls(&[own]),
            says("mine is over")
        ]),
    );
    chat.permission(true);
    chat.session().send_text("go");
    chat.until("first command", |e| e.event_type == ASKED);
    chat.session().send_text("run yours");
    chat.until_marks("own ");
    chat.permission(false);
    std::fs::write(dir.path().join("go"), "").unwrap();
    let question = chat.questions(1).remove(0);
    chat.session().authorize_once(&question.id).unwrap();
    chat.until_marks("own one ");
    assert!(ends_of(&chat, "own").is_empty(), "it still runs");
    std::fs::write(dir.path().join("stop"), "").unwrap();
    chat.report(1);
}

fn verdicts(path: &Path) -> Vec<String> {
    ledger(path)
        .iter()
        .filter(|e| e.event_type == op::DECISION)
        .map(|e| e.payload["verdict"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_question_left_by_a_crash_or_a_close_is_cancelled_once() {
    isolated!();
    let dir = tempfile::tempdir().unwrap();
    let first = chat(
        dir.path(),
        json!([calls(&[send("t", &[&mark("one")], true)]), says("sent")]),
    );
    first.session().send_text("go");
    let question = first.questions(1).remove(0);
    first.until("end of the turn", |e| e.event_type == ce::TURN_COMPLETED);
    // What a program that was killed now would leave behind.
    let killed = tempfile::tempdir().unwrap();
    let copy = killed.path().join("main.jsonl");
    std::fs::copy(dir.path().join("main.jsonl"), &copy).unwrap();
    assert!(verdicts(&copy).is_empty());
    first.close();
    for (root, path) in [
        (dir.path(), dir.path().join("main.jsonl")),
        (killed.path(), copy),
    ] {
        for _ in 0..2 {
            chat(root, json!([says("again")])).close();
            assert_eq!(verdicts(&path), ["cancelled"]);
        }
        let decided = ledger(&path);
        let decided = decided.iter().find(|e| e.event_type == op::DECISION);
        assert_eq!(decided.unwrap().payload["held"], question.payload["held"]);
        assert!(!root.join("marks").exists());
    }
}

/// `lattice -p` goes on with a conversation, and its gate only goes by rules.
#[test]
fn a_gate_that_only_goes_by_rules_ends_the_questions_that_were_left_too() {
    isolated!();
    let (dir, path) = killed_while_asking();
    let rules_only = |parts: &mut Parts| {
        parts.2.instances.get_mut("operations").unwrap().config =
            Some(json!({"stance":"deny","rulesOnly":true}));
    };
    open(dir.path(), path.clone(), json!([]), rules_only).close();
    assert_eq!(verdicts(&path), ["cancelled"]);
}

#[test]
fn a_question_does_not_come_along_into_a_branch() {
    isolated!();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("main.ledger");
    let script = json!([calls(&[send("t", &[&mark("one")], true)]), says("sent")]);
    let first = open(dir.path(), path.clone(), script, |_| {});
    first.session().send_text("go");
    let question = first.questions(1).remove(0);
    let branch = dir.path().join("branch.ledger");
    let through = first.reader.snapshot_end();
    EventLog::fork(&path, through, &branch, "branch").unwrap();
    for _ in 0..2 {
        let chat = open(dir.path(), branch.clone(), json!([]), |_| {});
        chat.until("grants", |e| {
            e.stream == "branch" && e.event_type == op::STATE
        });
        let decided = chat.all(|e| e.event_type == op::DECISION);
        assert_eq!(decided.len(), 1);
        assert_eq!(decided[0].payload["verdict"], "cancelled");
        let reason = decided[0].reason.as_deref().unwrap();
        assert!(reason.contains("branches from"), "{reason}");
        chat.session
            .as_ref()
            .unwrap()
            .authorize_once(&question.id)
            .unwrap();
        chat.close();
    }
    assert_eq!(first.count(op::DECISION), 0, "the first one still asks");
    first.session().authorize_once(&question.id).unwrap();
    first.report(1);
    assert_eq!(first.marks(), "one ");
}

/// The ledger of a program that ended while an expert's question was open.
fn killed_while_asking() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let chat = chat(
        dir.path(),
        json!([calls(&[send("t", &[&mark("one")], true)]), says("sent")]),
    );
    chat.session().send_text("go");
    chat.questions(1);
    chat.until("end of the turn", |e| e.event_type == ce::TURN_COMPLETED);
    let killed = tempfile::tempdir().unwrap();
    let copy = killed.path().join("main.jsonl");
    std::fs::copy(dir.path().join("main.jsonl"), &copy).unwrap();
    assert!(verdicts(&copy).is_empty());
    (killed, copy)
}

#[test]
fn a_worker_cannot_install_skills() {
    isolated!();
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), json!([]));
    for expert in EXPERTS {
        let (_, _, assembly) = preset::expert_assembly(&cfg, expert).unwrap();
        assert!(!assembly.instances.contains_key("skill-installer"));
        assert_eq!(
            assembly.instances["trust"].config.as_ref().unwrap()["stance"],
            "deny"
        );
    }
}
