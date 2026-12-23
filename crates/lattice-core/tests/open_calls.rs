//! What becomes of a tool call when the component that took it goes away.
//!
//! A component that is still inside `handle` holds a delivery, which the kernel
//! sees. One that has returned and means to answer later holds nothing but the
//! call, which is merely open on the ledger. Both owe an answer.
//!
//! And of one whose component runs past its deadline: it gets one ending.
#![cfg(unix)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use lattice_core::{core_events as ce, *};
use serde_json::{json, Value};

/// Only bounds a wait that has failed.
const PATIENCE: Duration = Duration::from_secs(20);

fn component(name: &str, inputs: Vec<PortDecl>, outputs: Vec<PortDecl>) -> ComponentManifest {
    ComponentManifest {
        name: name.into(),
        version: "0.0.0".into(),
        entry: format!("builtin:{name}"),
        inputs,
        outputs,
        ..Default::default()
    }
}

const CALLS: [&str; 2] = [ce::TOOL_EXEC_STARTED, ce::MODEL_CALL_STARTED];
const ANSWERS: [&str; 2] = [ce::TOOL_EXEC_COMPLETED, ce::MODEL_CALL_COMPLETED];

/// A driver that asks for tools, and up to three components on its wire.
struct Setup {
    seats: Vec<Seat>,
}

struct Seat {
    manifest: ComponentManifest,
    factory: Option<Factory>,
    config: Option<Value>,
}

/// What a component makes of a call.
#[derive(Clone, Copy)]
enum Takes {
    /// Returns without an answer, except that the tool `crash` panics
    Accepts,
    /// Passes the call on, except that the tool `crash` panics
    PassesOn,
}

impl Component for Takes {
    fn handle(&mut self, _: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        if event.payload["tool"] == "crash" {
            panic!("broken on purpose");
        }
        if let Takes::PassesOn = self {
            let copy = EventDraft::new(ce::TOOL_EXEC_STARTED, &[&event.id], event.payload.clone());
            ctx.emit("forward", copy);
        }
    }
}

fn input() -> Vec<PortDecl> {
    vec![PortDecl::new("in", &CALLS)]
}

impl Seat {
    fn new(name: &str, takes: Takes, outputs: Vec<PortDecl>) -> Self {
        Self {
            manifest: component(name, input(), outputs),
            factory: Some(Box::new(move |_| Box::new(takes))),
            config: None,
        }
    }

    /// Runs tools, whichever it is asked for.
    fn provider(name: &str) -> Self {
        let outcome = PortDecl::new("outcome", &[ce::TOOL_EXEC_COMPLETED]);
        Self::new(name, Takes::Accepts, vec![outcome])
    }

    /// Declares the tools it runs, so that it is sent no others.
    fn owner(name: &str, tools: &[&str]) -> Self {
        let mut seat = Self::provider(name);
        let tools = tools.iter().map(|tool| json!({"name": tool}));
        seat.manifest.tools = tools.collect();
        seat
    }

    /// Lets calls through, or answers them itself.
    fn gate(name: &str, takes: Takes) -> Self {
        let forward = PortDecl::new("forward", &[ce::TOOL_EXEC_STARTED]);
        let verdict = PortDecl::new("verdict", &[ce::TOOL_EXEC_COMPLETED]);
        Self::new(name, takes, vec![forward, verdict])
    }

    /// Sees calls and has no way to answer them.
    fn observer(name: &str) -> Self {
        Self::new(name, Takes::Accepts, vec![])
    }

    /// A provider in a process of its own, speaking the bridge protocol.
    fn process(directory: &Path, body: &str) -> Self {
        let script = directory.join("provider.py");
        std::fs::write(&script, format!("{CHILD_PRELUDE}\n{body}")).unwrap();
        let mut seat = Self::provider("provider");
        seat.manifest.runtime = RuntimeKind::Process;
        seat.manifest.entry = format!("python3 {}", script.display());
        seat.factory = None;
        seat
    }
}

impl Setup {
    /// All of them hear the driver; `wires` adds more.
    fn start(self, wires: &[(&str, &str)]) -> Running {
        self.start_with(wires, KernelOptions::default())
    }

    fn start_with(self, wires: &[(&str, &str)], options: KernelOptions) -> Running {
        let out = PortDecl::new("out", &CALLS);
        let driver = component(
            "driver",
            vec![PortDecl::new("faults", &[ce::INTERRUPTED])],
            vec![out],
        );
        let mut registry = HashMap::from([("driver".to_string(), driver)]);
        let mut factories: HashMap<String, Factory> = HashMap::new();
        factories.insert("driver".into(), Box::new(|_| Box::new(Takes::Accepts)));
        let mut assembly = AssemblyManifest {
            instances: [("driver".into(), ComponentInstance::new("driver", None))].into(),
            wires: wires.iter().map(|(a, b)| Wire::new(a, b)).collect(),
        };
        for seat in self.seats {
            let name = seat.manifest.name.clone();
            let instance = ComponentInstance::new(&name, seat.config);
            assembly.instances.insert(name.clone(), instance);
            if !wires.iter().any(|(_, to)| *to == format!("{name}.in")) {
                let wire = Wire::new("driver.out", &format!("{name}.in"));
                assembly.wires.push(wire);
            }
            if let Some(factory) = seat.factory {
                factories.insert(name.clone(), factory);
            }
            registry.insert(name, seat.manifest);
        }
        let mut kernel = Kernel::start(&assembly, &registry, &mut factories, options).unwrap();
        let wakes = kernel.take_wake_receiver().unwrap();
        Running { kernel, wakes }
    }
}

fn start(seats: impl Into<Vec<Seat>>) -> Running {
    let seats = seats.into();
    Setup { seats }.start(&[])
}

struct Running {
    kernel: Kernel,
    wakes: mpsc::Receiver<()>,
}

impl Running {
    fn ask(&mut self, tool: &str) {
        self.ask_for(ce::TOOL_EXEC_STARTED, tool);
    }

    fn ask_for(&mut self, kind: &str, tool: &str) {
        let call = if kind == ce::TOOL_EXEC_STARTED {
            json!({"call": tool, "tool": tool, "arguments": {}})
        } else {
            json!({"model": "m", "input": {"parts": [], "fingerprint": "sha256:x"}})
        };
        let call = EventDraft::new(kind, &[], call);
        self.kernel.injector("driver").emit("out", call);
        self.run();
    }

    fn run(&mut self) {
        self.kernel.run_until_quiescent().unwrap();
    }

    /// Run whenever woken, as a host does, until `call` has an ending.
    fn run_until_settled(&mut self, call: &str) {
        self.run();
        while self.endings(call).is_empty() {
            let woken = self.wakes.recv_timeout(PATIENCE);
            woken.unwrap_or_else(|_| panic!("nothing woke the host to settle {call}"));
            self.run();
        }
    }

    fn all(&self, event_type: &str) -> Vec<EventEnvelope> {
        let events = self.kernel.log().replay(1).unwrap().into_iter();
        events.filter(|e| e.event_type == event_type).collect()
    }

    /// What ended `call`, for each ending of any copy of it.
    fn endings(&self, call: &str) -> Vec<Value> {
        let started = self.all(ce::TOOL_EXEC_STARTED).into_iter();
        let copies: Vec<_> = started.filter(|e| e.payload["call"] == call).collect();
        assert!(!copies.is_empty(), "{call} was never asked for");
        let events = self.kernel.log().replay(1).unwrap().into_iter();
        let ends = |e: &EventEnvelope| copies.iter().any(|copy| ce::ends_call(e, &copy.id));
        let endings = events.filter(ends);
        endings
            .map(|e| match e.event_type.as_str() {
                ce::INTERRUPTED => e.payload["by"].clone(),
                _ => e.payload["status"].clone(),
            })
            .collect()
    }

    fn uninstall(&mut self, instance: &str) {
        let reason = "the person removed it";
        self.kernel.uninstall(instance, reason, &[]).unwrap();
    }
}

/// `lines` yields one line at a time; `say` writes one.
const CHILD_PRELUDE: &str = r#"
import json, os, signal, sys
def say(message):
    print(json.dumps(message), flush=True)
def processed():
    say({"processed": True})
def lines():
    for line in sys.stdin:
        yield json.loads(line)
config = json.loads(sys.stdin.readline())["hello"].get("config") or {}
"#;

#[test]
fn a_crash_settles_the_calls_the_component_accepted_earlier() {
    let mut stream = start([Seat::provider("provider")]);
    stream.ask("first");
    stream.ask("second");
    assert!(stream.endings("first").is_empty());
    stream.ask("crash");
    for call in ["first", "second", "crash"] {
        assert_eq!(stream.endings(call), ["crash"], "{call}");
    }
    // Whoever asked is told.
    let told = |e: &EventEnvelope| stream.kernel.witnessed_by("driver", &e.id).unwrap();
    assert!(stream.all(ce::INTERRUPTED).iter().all(told));
    stream.kernel.shutdown();
}

#[test]
fn an_uninstall_settles_the_calls_the_component_accepted_earlier() {
    let mut stream = start([Seat::owner("provider", &["accept"])]);
    stream.ask("accept");
    while stream.wakes.try_recv().is_ok() {}
    stream.uninstall("provider");
    assert_eq!(stream.endings("accept"), ["removed"]);
    // The ending is on its way to whoever asked, and the host has to run for it.
    stream.wakes.try_recv().expect("the host is woken");
    stream.kernel.shutdown();
}

#[test]
fn a_replacement_settles_the_calls_its_predecessor_accepted() {
    let mut stream = start([Seat::provider("provider")]);
    let again: Factory = Box::new(|_| Box::new(Takes::Accepts));
    stream
        .kernel
        .adopt_factories([("provider".to_string(), again)].into());
    stream.ask("before");
    let replaced = stream
        .kernel
        .replace("provider", "provider", None, "another one", &[]);
    replaced.unwrap();
    stream.ask("after");
    assert_eq!(stream.endings("before"), ["replaced"]);
    assert!(stream.endings("after").is_empty());
    stream.kernel.shutdown();
}

#[test]
fn an_observer_that_leaves_does_not_end_the_call() {
    let mut stream = start([
        Seat::owner("provider", &["accept"]),
        Seat::observer("observer"),
    ]);
    stream.ask("accept");
    stream.uninstall("observer");
    stream.run();
    assert!(stream.endings("accept").is_empty());
    stream.uninstall("provider");
    assert_eq!(stream.endings("accept"), ["removed"]);
    stream.kernel.shutdown();
}

/// Returns without an answer, whatever the tool.
struct Holds;
impl Component for Holds {
    fn handle(&mut self, _: &str, _: &EventEnvelope, _: &mut Ctx) {}
}

/// Neither an observer nor a gate beside it: the provider still works on it.
#[test]
fn a_crash_over_a_call_of_somebody_else_does_not_end_it() {
    for crashing in [Seat::observer("other"), Seat::gate("other", Takes::Accepts)] {
        let mut provider = Seat::owner("provider", &["crash"]);
        provider.factory = Some(Box::new(|_| Box::new(Holds)));
        let mut stream = start([provider, crashing]);
        stream.ask("crash");
        assert_eq!(stream.all(ce::COMPONENT_CRASHED).len(), 1);
        assert!(stream.endings("crash").is_empty());
        stream.uninstall("provider");
        assert_eq!(stream.endings("crash"), ["removed"]);
        stream.kernel.shutdown();
    }
}

/// A gate that keeps a call, for example until a person decides, owes it as
/// much as a tool does. Once it has passed the call on, it does not.
#[test]
fn a_gate_owes_the_calls_it_has_not_passed_on() {
    for (takes, after_gate, after_provider) in [
        (Takes::Accepts, vec!["removed"], vec!["removed"]),
        (Takes::PassesOn, vec![], vec!["removed"]),
    ] {
        let seats = vec![
            Seat::gate("gate", takes),
            Seat::owner("provider", &["accept"]),
        ];
        let mut stream = Setup { seats }.start(&[("gate.forward", "provider.in")]);
        stream.ask("accept");
        assert!(stream.endings("accept").is_empty());
        stream.uninstall("gate");
        stream.run();
        assert_eq!(stream.endings("accept"), after_gate);
        stream.uninstall("provider");
        assert_eq!(stream.endings("accept"), after_provider);
        stream.kernel.shutdown();
    }
}

/// With a gate beside it on the wire, a tool still belongs to its provider.
#[test]
fn a_call_belongs_to_the_component_that_declares_its_tool() {
    for leaving in ["gate", "provider"] {
        let mut stream = start([
            Seat::owner("provider", &["accept"]),
            Seat::gate("gate", Takes::Accepts),
        ]);
        stream.ask("accept");
        stream.uninstall(leaving);
        let ended = !stream.endings("accept").is_empty();
        assert_eq!(ended, leaving == "provider", "{leaving} leaves");
        stream.kernel.shutdown();
    }
}

/// Without a declared owner, the call lives as long as anybody can answer it.
#[test]
fn the_last_component_that_can_answer_a_call_owes_it() {
    let mut stream = start([
        Seat::provider("one"),
        Seat::provider("two"),
        Seat::observer("observer"),
    ]);
    stream.ask("accept");
    stream.uninstall("one");
    assert!(stream.endings("accept").is_empty());
    stream.uninstall("two");
    assert_eq!(stream.endings("accept"), ["removed"]);
    stream.kernel.shutdown();
}

/// Neither says whose call it is, so the one that breaks over it ends it: the
/// other may never have meant to answer.
#[test]
fn a_crash_over_a_call_without_an_owner_ends_it() {
    let mut ignoring = Seat::provider("ignoring");
    ignoring.factory = Some(Box::new(|_| Box::new(Holds)));
    let mut stream = start([Seat::provider("crashing"), ignoring]);
    stream.ask("crash");
    assert_eq!(stream.endings("crash"), ["crash"]);
    stream.kernel.shutdown();
}

/// Cannot start.
struct Broken;
impl Component for Broken {
    fn restore(&mut self, ctx: &mut Ctx) {
        ctx.fail("restore", "broken on purpose", &[]);
    }
    fn handle(&mut self, _: &str, _: &EventEnvelope, _: &mut Ctx) {}
}

/// The place stays empty, and nobody in it can answer anything.
#[test]
fn a_replacement_that_fails_leaves_no_call_open() {
    let mut stream = start([Seat::provider("one"), Seat::provider("two")]);
    stream.ask("accept");
    while stream.wakes.try_recv().is_ok() {}
    let broken: Factory = Box::new(|_| Box::new(Broken));
    stream
        .kernel
        .adopt_factories([("two".to_string(), broken)].into());
    let replaced = stream.kernel.replace("two", "two", None, "another", &[]);
    assert!(replaced.is_err());
    assert!(stream.endings("accept").is_empty(), "one is still there");
    stream.uninstall("one");
    assert_eq!(stream.endings("accept"), ["removed"]);
    // Emptied before, it is still removed under its name.
    stream.uninstall("two");
    let removed = stream.all(ce::COMPONENT_REMOVED);
    assert_eq!(removed[1].payload["component"], "two");
    assert!(!stream.kernel.component_registry().contains_key("two"));
    stream.kernel.shutdown();

    let mut stream = start([Seat::provider("only")]);
    stream.ask("accept");
    while stream.wakes.try_recv().is_ok() {}
    let broken: Factory = Box::new(|_| Box::new(Broken));
    stream
        .kernel
        .adopt_factories([("only".to_string(), broken)].into());
    let replaced = stream.kernel.replace("only", "only", None, "another", &[]);
    assert!(replaced.is_err());
    assert_eq!(stream.endings("accept"), ["replaced"]);
    stream.wakes.try_recv().expect("the host is woken");
    stream.kernel.shutdown();
}

/// An observer that hears a request is nobody to answer it.
#[test]
fn a_request_that_only_an_observer_hears_ends_at_once() {
    let mut stream = start([
        Seat::owner("provider", &["accept"]),
        Seat::observer("observer"),
    ]);
    stream.uninstall("provider");
    stream.ask("accept");
    assert_eq!(stream.endings("accept"), ["no_provider"]);
    stream.kernel.shutdown();
}

// ── The component's process ends while it is idle ───────

/// Takes a call, acknowledges it, and leaves once `go` has a line.
/// `life` closes with it.
const ACCEPTS_THEN_LEAVES: &str = r#"
life = open(config["life"], "w")
for message in lines():
    if "deliver" in message:
        processed()
        open(config["go"]).readline()
        if config["how"] == "crash":
            os.kill(os.getpid(), signal.SIGKILL)
        sys.exit(0)
"#;

fn fifo(directory: &Path, name: &str) -> PathBuf {
    let path = directory.join(name);
    let made = Command::new("mkfifo").arg(&path).status().unwrap();
    assert!(made.success());
    path
}

/// Tells without a clock that a process is gone: its end of the pipe closed.
struct Life(PathBuf, mpsc::Receiver<()>);

impl Life {
    fn new(directory: &Path) -> Self {
        let path = fifo(directory, "life");
        let (ended, end) = mpsc::channel();
        let pipe = path.clone();
        std::thread::spawn(move || {
            let pipe = BufReader::new(std::fs::File::open(pipe).unwrap());
            assert_eq!(pipe.lines().count(), 0);
            let _ = ended.send(());
        });
        Self(path, end)
    }

    fn over(&self) {
        self.1.recv_timeout(PATIENCE).expect("the process ends");
    }
}

/// The kernel is idle when the process leaves, and is not told by a run of its
/// own, because the process waits for `ask` to return.
fn leaves_while_idle(directory: &Path, how: &str) -> Running {
    let life = Life::new(directory);
    let go = fifo(directory, "go");
    let mut seat = Seat::process(directory, ACCEPTS_THEN_LEAVES);
    seat.config = Some(json!({"life": life.0, "go": go, "how": how}));
    let mut stream = start([seat, Seat::observer("observer")]);
    stream.ask("accept");
    // Kept open until it is gone: a reader can miss a pipe that is opened and
    // closed at once.
    let mut go = std::fs::OpenOptions::new().write(true).open(go).unwrap();
    go.write_all(b"go\n").unwrap();
    life.over();
    stream
}

#[test]
fn a_process_that_ends_while_idle_is_a_crash_that_wakes_the_host() {
    for how in ["exit", "crash"] {
        let directory = tempfile::tempdir().unwrap();
        let mut stream = leaves_while_idle(directory.path(), how);
        stream.run_until_settled("accept");
        assert_eq!(stream.endings("accept"), ["crash"], "{how}");
        let crashes = stream.all(ce::COMPONENT_CRASHED);
        assert_eq!(crashes.len(), 1);
        assert_eq!(crashes[0].payload["component"], "provider");
        assert_eq!(crashes[0].payload["processing"], Value::Null);
        // It is gone: the next request finds nobody.
        stream.ask("next");
        assert_eq!(stream.endings("next"), ["no_provider"]);
        stream.kernel.shutdown();
    }
}

/// The news of a process that ended can arrive after its place was taken.
#[test]
fn the_end_of_a_process_is_not_blamed_on_its_successor() {
    let directory = tempfile::tempdir().unwrap();
    let mut stream = leaves_while_idle(directory.path(), "exit");
    // One wake was for the request. With the other the report is queued, and it
    // is not read yet, because the kernel does not run.
    for _ in 0..2 {
        let woken = stream.wakes.recv_timeout(PATIENCE);
        woken.expect("the end of the process wakes the host");
    }
    // The successor starts its process only when it is needed, so that nothing
    // but its place tells it from the one before.
    let config = json!({"life": "/dev/null", "go": "/dev/null", "how": "exit", "lazy": true});
    let replaced = stream
        .kernel
        .replace("provider", "provider", Some(config), "another one", &[]);
    replaced.unwrap();
    stream.run();
    assert_eq!(stream.endings("accept"), ["replaced"]);
    assert!(stream.all(ce::COMPONENT_CRASHED).is_empty());
    stream.ask("next");
    stream.run_until_settled("next");
    assert_eq!(stream.endings("next"), ["crash"]);
    stream.kernel.shutdown();
}

/// Being told to stop, and leaving, is no crash.
#[test]
fn a_process_that_stops_when_told_is_no_crash() {
    let directory = tempfile::tempdir().unwrap();
    let stops =
        "for message in lines():\n    if 'stop' in message:\n        break\n    processed()\n";
    let mut stream = start([Seat::process(directory.path(), stops)]);
    stream.ask("accept");
    let log = stream.kernel.shutdown();
    let events = log.replay(1).unwrap();
    assert!(events.iter().all(|e| e.event_type != ce::COMPONENT_CRASHED));
}

// ── The component runs past its deadline ────────────────

/// What it does once it is told to stop.
#[derive(Clone, Copy)]
enum Stopped {
    Answers(&'static str),
    Returns,
    Breaks,
    /// Stays, until the test is over
    Stays,
}

/// Does nothing until it is told to stop. The deadline is the only one to do
/// that here, so the order of events does not depend on the clock.
struct Slow(
    Stopped,
    std::sync::Arc<std::sync::Mutex<mpsc::Receiver<()>>>,
);

impl Component for Slow {
    fn handle(&mut self, _: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        while !ctx.cancelled() {
            std::thread::sleep(Duration::from_millis(1));
        }
        match self.0 {
            Stopped::Answers(status) => {
                let kind = match event.event_type.as_str() {
                    ce::MODEL_CALL_STARTED => ce::MODEL_CALL_COMPLETED,
                    _ => ce::TOOL_EXEC_COMPLETED,
                };
                let call = &event.payload["call"];
                let answer = json!({"call": call, "status": status, "result": "half of it"});
                ctx.emit("outcome", EventDraft::new(kind, &[&event.id], answer));
            }
            Stopped::Returns => {}
            Stopped::Breaks => panic!("broken on purpose"),
            Stopped::Stays => drop(self.1.lock().unwrap().recv()),
        }
    }
}

/// The sender is what `Stays` waits for.
fn slow(name: &str, stopped: Stopped) -> (Seat, mpsc::Sender<()>) {
    let (over, wait) = mpsc::channel();
    let wait = std::sync::Arc::new(std::sync::Mutex::new(wait));
    let mut seat = Seat::provider(name);
    seat.manifest.outputs = vec![PortDecl::new("outcome", &ANSWERS)];
    seat.manifest.handle_timeout_ms = Some(1);
    seat.factory = Some(Box::new(move |_| Box::new(Slow(stopped, wait.clone()))));
    (seat, over)
}

fn types(stream: &Running) -> Vec<String> {
    let events = stream.kernel.log().replay(1).unwrap().into_iter();
    let events = events.filter(|e| e.event_type != ce::STREAM_OPENED);
    events.map(|e| e.event_type).collect()
}

#[test]
fn what_a_component_answers_after_its_deadline_is_the_only_ending() {
    for (call, answer) in CALLS.into_iter().zip(ANSWERS) {
        for status in ["cancelled", "ok"] {
            let (seat, _over) = slow("provider", Stopped::Answers(status));
            let mut stream = start([seat]);
            stream.ask_for(call, "slow");
            assert_eq!(types(&stream), [call, ce::DEADLINE_EXCEEDED, answer]);
            let events = stream.kernel.log().replay(2).unwrap();
            assert_eq!(events[1].causes, [events[0].id.clone()]);
            let deadline = json!({"component": "provider", "timeoutMs": 1});
            assert_eq!(events[1].payload, deadline);
            // The answer is as the component wrote it.
            assert_eq!(events[2].causes, [events[0].id.clone()]);
            assert_eq!(events[2].payload["status"], status);
            let reader = stream.kernel.log().reader();
            assert!(reader.ran_out_of_time(&events[2]).unwrap());
            stream.kernel.shutdown();
        }
    }
}

#[test]
fn a_process_that_answers_after_its_deadline_gives_the_only_ending() {
    let directory = tempfile::tempdir().unwrap();
    let answers = r#"
for message in lines():
    if "deliver" in message:
        event = message["deliver"]["event"]
    elif "cancel" in message:
        say({"emit": {"port": "outcome", "type": "core.tool.exec_completed", "causes": [event["id"]],
            "payload": {"call": event["payload"]["call"], "status": "cancelled", "result": "half"}}})
        processed()
    elif "stop" in message:
        break
"#;
    let mut seat = Seat::process(directory.path(), answers);
    seat.manifest.handle_timeout_ms = Some(1);
    let mut stream = start([seat]);
    stream.ask("slow");
    let ending = ce::TOOL_EXEC_COMPLETED;
    assert_eq!(types(&stream), [CALLS[0], ce::DEADLINE_EXCEEDED, ending]);
    stream.kernel.shutdown();
}

#[test]
fn a_component_that_stops_without_an_answer_leaves_a_deadline_interruption() {
    for call in CALLS {
        let (seat, _over) = slow("provider", Stopped::Returns);
        let mut stream = start([seat]);
        stream.ask_for(call, "slow");
        assert_eq!(
            types(&stream),
            [call, ce::DEADLINE_EXCEEDED, ce::INTERRUPTED]
        );
        let ending = &stream.all(ce::INTERRUPTED)[0];
        assert_eq!(ending.payload["by"], "deadline");
        assert!(stream.kernel.witnessed_by("driver", &ending.id).unwrap());
        // It is still there, and is asked again.
        assert!(stream.all(ce::COMPONENT_CRASHED).is_empty());
        stream.kernel.shutdown();
    }
}

#[test]
fn a_component_that_does_not_stop_is_given_up_on_after_the_grace_period() {
    for stopped in [Stopped::Breaks, Stopped::Stays] {
        let (seat, over) = slow("provider", stopped);
        let grace_period = Duration::from_millis(50);
        let options = KernelOptions {
            grace_period,
            ..Default::default()
        };
        let mut stream = Setup { seats: vec![seat] }.start_with(&[], options);
        stream.ask("slow");
        assert_eq!(stream.endings("slow"), ["deadline"]);
        assert_eq!(stream.all(ce::COMPONENT_CRASHED).len(), 1);
        drop(over);
        stream.kernel.shutdown();
    }
}

/// Slow to look at a call is not slow to answer it.
#[test]
fn the_deadline_of_an_observer_does_not_end_the_call() {
    let (mut observer, _over) = slow("observer", Stopped::Returns);
    observer.manifest.outputs.clear();
    let mut stream = start([Seat::owner("provider", &["slow"]), observer]);
    stream.ask("slow");
    let deadlines = stream.all(ce::DEADLINE_EXCEEDED);
    assert_eq!(deadlines[0].payload["component"], "observer");
    assert!(stream.endings("slow").is_empty());
    // Nor does it make the provider's own answer a late one.
    let asked = &deadlines[0].causes[0];
    let answer = json!({"call": "slow", "status": "cancelled", "result": "stopped"});
    let answer = EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[asked], answer);
    stream.kernel.injector("provider").emit("outcome", answer);
    stream.run();
    assert_eq!(stream.endings("slow"), ["cancelled"]);
    let answer = &stream.all(ce::TOOL_EXEC_COMPLETED)[0];
    let reader = stream.kernel.log().reader();
    assert!(!reader.ran_out_of_time(answer).unwrap());
    stream.kernel.shutdown();
}
