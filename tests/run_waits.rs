//! `Run` waits for its command. What ends the wait, what an interrupt reaches,
//! and what moving a command to the background keeps.
//!
//! No clock decides anything here. A command says on a named pipe that it is
//! up, and waits on another one until the test lets it go on; its pipe closes
//! when nothing of it is left.
#![cfg(unix)]

#[path = "common/own_home.rs"]
mod own_home;

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use lattice_core::{DriverEvent, StreamDriver};
use serde_json::{json, Value};

use lattice::components::shell_tools::{self, COMMAND_STARTED, MOVE_CHANNEL};
use lattice::components::{minimal_loop, scripted_model, silent_ui};
use lattice::core_events as ce;
use lattice::daemon::{ClientMessage, Daemon};
use lattice::preset::{self, PresetConfig};
use lattice::view::commands::Commands;
use lattice::{
    AssemblyManifest, Component, ComponentInstance, ComponentManifest, Ctx, EventDraft,
    EventEnvelope, EventLog, Factory, Kernel, KernelOptions, PortDecl, RenderEvent, RuntimeKind,
    Session, StreamHost, StreamTemplate, Wire,
};

/// Bounds a wait for something that is not coming. What is awaited has already
/// been caused, so a slow machine only takes longer.
const PATIENCE: Duration = Duration::from_secs(30);

/// A command that says `up`, waits, and says `survived` if it is still there
/// when told to go on.
struct Work {
    said: mpsc::Receiver<String>,
    go: std::fs::File,
    command: String,
}

impl Work {
    fn new(directory: &Path, name: &str) -> Self {
        let fifo = |end: &str| -> PathBuf {
            let path = directory.join(format!("{name}-{end}"));
            let made = std::process::Command::new("mkfifo").arg(&path).status();
            assert!(made.unwrap().success());
            path
        };
        let (life, hold) = (fifo("life"), fifo("hold"));
        // Read and write, so that opening waits for nobody and a write to a
        // pipe nobody reads any more is harmless.
        let mut both = std::fs::OpenOptions::new();
        let go = both.read(true).write(true).open(&hold).unwrap();
        let command = format!(
            "exec 9>'{}'; echo before; echo up >&9; read -r _ <'{}'; echo after; echo survived >&9",
            life.display(),
            hold.display()
        );
        let (lines, said) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(std::fs::File::open(life).unwrap()).lines() {
                if lines.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self { said, go, command }
    }

    fn up(&self) {
        assert_eq!(self.said.recv_timeout(PATIENCE).unwrap(), "up");
    }

    fn release(&mut self) {
        self.go.write_all(b"go\n").unwrap();
    }

    /// Let it go on, and see whether anything of it is left to do so.
    fn survived(mut self) -> bool {
        self.release();
        match self.said.recv_timeout(PATIENCE) {
            Ok(line) => line == "survived",
            Err(mpsc::RecvTimeoutError::Disconnected) => false,
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("neither gone nor answering"),
        }
    }
}

struct Quiet;
impl Component for Quiet {
    fn handle(&mut self, _: &str, _: &EventEnvelope, _: &mut Ctx) {}
}

/// A shell, and a frontend that asks it for commands itself. What it sends
/// from `held` only reaches a gate that never forwards anything.
fn assembled(shell: ComponentManifest, config: Value, options: KernelOptions) -> Kernel {
    assembled_without("", shell, config, options)
}

/// As [`assembled`], with nothing connected to this port.
fn assembled_without(
    port: &str,
    shell: ComponentManifest,
    config: Value,
    options: KernelOptions,
) -> Kernel {
    let mut ui = silent_ui::manifest();
    for port in ["run", "held"] {
        let port = PortDecl::new(port, &[ce::TOOL_EXEC_STARTED]);
        ui.outputs.push(port);
    }
    let gate = ComponentManifest {
        name: "gate".into(),
        inputs: vec![PortDecl::new("review", &[ce::TOOL_EXEC_STARTED])],
        outputs: vec![PortDecl::new("forward", &[ce::TOOL_EXEC_STARTED])],
        ..Default::default()
    };
    let mut factories: HashMap<String, Factory> = HashMap::new();
    factories.insert(silent_ui::NAME.into(), Box::new(|_| Box::new(Quiet)));
    factories.insert("gate".into(), Box::new(|_| Box::new(Quiet)));
    factories.insert(
        shell_tools::NAME.into(),
        Box::new(|c| Box::new(shell_tools::ShellTools::from_config(c))),
    );
    let mut assembly = AssemblyManifest {
        instances: [
            ("ui".into(), ComponentInstance::new(silent_ui::NAME, None)),
            (
                "phone".into(),
                ComponentInstance::new(silent_ui::NAME, None),
            ),
            ("gate".into(), ComponentInstance::new("gate", None)),
            (
                "shell".into(),
                ComponentInstance::new(shell_tools::NAME, Some(config)),
            ),
        ]
        .into(),
        wires: vec![
            Wire::new("ui.run", "shell.execute"),
            Wire::new("ui.held", "gate.review"),
            Wire::new("ui.interrupt", "shell.control"),
            Wire::new("ui.answer", "shell.answer"),
            Wire::new("phone.answer", "shell.answer"),
        ],
    };
    assembly.wires.retain(|wire| wire.to != port);
    let registry = [
        (silent_ui::NAME.into(), ui),
        ("gate".into(), gate),
        (shell_tools::NAME.into(), shell),
    ];
    Kernel::start(&assembly, &registry.into(), &mut factories, options).unwrap()
}

/// A stream that runs by itself, and what it recorded so far.
struct Stream {
    driver: StreamDriver,
    news: mpsc::Receiver<DriverEvent>,
    events: Vec<Arc<EventEnvelope>>,
}

impl Stream {
    fn of(kernel: Kernel) -> Self {
        let driver = StreamDriver::spawn(kernel);
        let news = driver.subscribe();
        Self {
            driver,
            news,
            events: Vec::new(),
        }
    }

    /// With `workers` commands at once.
    fn new(workers: usize) -> Self {
        let mut shell = shell_tools::manifest();
        shell.concurrency = Some(workers);
        Self::of(assembled(shell, json!({}), KernelOptions::default()))
    }

    /// The first event like this, whether it is recorded already or still to come.
    fn until(&mut self, what: &str, like: impl Fn(&EventEnvelope) -> bool) -> EventEnvelope {
        let deadline = Instant::now() + PATIENCE;
        let mut at = 0;
        loop {
            if let Some(event) = self.events[at..].iter().find(|event| like(event)) {
                return event.as_ref().clone();
            }
            at = self.events.len();
            let left = deadline.saturating_duration_since(Instant::now());
            match self.news.recv_timeout(left) {
                Ok(DriverEvent::Appended(event)) => self.events.push(event),
                Ok(_) => {}
                Err(_) => panic!("no {what} in {:#?}", self.events),
            }
        }
    }

    fn emit(&self, port: &str, draft: EventDraft) {
        self.driver.inject("ui", port, draft).unwrap();
    }

    fn ask(&self, port: &str, call: &str, causes: &[&str], arguments: Value) {
        let request = json!({"call": call, "tool": "Run", "arguments": arguments});
        self.emit(
            port,
            EventDraft::new(ce::TOOL_EXEC_STARTED, causes, request),
        );
    }

    /// Run this and wait until its process says so: the event that tells it.
    fn run(&mut self, call: &str, work: &Work) -> EventEnvelope {
        self.ask("run", call, &[], json!({"command": work.command}));
        let started = self.started(call);
        work.up();
        started
    }

    fn started(&mut self, call: &str) -> EventEnvelope {
        self.until("command", |e| {
            e.event_type == COMMAND_STARTED && e.payload["call"] == call
        })
    }

    /// Returns when the interrupt has reached whatever it reaches: events are
    /// dealt with one after the other, and the next one is on the ledger.
    fn interrupt(&mut self) {
        self.driver.interrupt("ui", "interrupt").unwrap();
        let next = json!({"channel": "next"});
        self.emit("answer", EventDraft::new(ce::EXTERNAL_INPUT, &[], next));
        self.until("next event", |e| e.payload["channel"] == "next");
    }

    fn move_command(&self, started: &str) {
        let request = json!({"channel": MOVE_CHANNEL, "started": started});
        self.emit("answer", EventDraft::new(ce::EXTERNAL_INPUT, &[], request));
    }

    fn outcome(&mut self, call: &str) -> EventEnvelope {
        self.until("outcome", |e| {
            e.event_type == ce::TOOL_EXEC_COMPLETED && e.payload["call"] == call
        })
    }

    /// Everything recorded, once the stream is closed.
    fn close(self) -> Vec<EventEnvelope> {
        let events = self.driver.stop().unwrap().replay(1).unwrap();
        let faults: Vec<_> = of_type(&events, ce::ERROR);
        assert!(faults.is_empty(), "{faults:#?}");
        events
    }
}

fn of_type<'a>(events: &'a [EventEnvelope], kind: &str) -> Vec<&'a EventEnvelope> {
    events.iter().filter(|e| e.event_type == kind).collect()
}

/// What ended `call`, by the shared predicate, over every copy of the request.
fn endings<'a>(events: &'a [EventEnvelope], call: &str) -> Vec<&'a EventEnvelope> {
    let started: Vec<_> = of_type(events, ce::TOOL_EXEC_STARTED)
        .into_iter()
        .filter(|e| e.payload["call"] == call)
        .collect();
    let ends = |e: &&EventEnvelope| started.iter().any(|s| ce::ends_call(e, &s.id));
    events.iter().filter(ends).collect()
}

fn assert_cancelled(events: &[EventEnvelope], call: &str) {
    let endings = endings(events, call);
    assert_eq!(endings.len(), 1, "{call}: {endings:#?}");
    assert_eq!(endings[0].payload["status"], "cancelled", "{call}");
}

/// The shell as a child process of the kernel, as an assembly may choose.
fn process_form() -> ComponentManifest {
    let mut shell = shell_tools::manifest();
    shell.runtime = RuntimeKind::Process;
    shell.entry = format!("{} component shell-tools", env!("CARGO_BIN_EXE_lattice"));
    shell
}

// ── Waiting ─────────────────────────────────────────────

/// `yieldAfterMs` at zero used to hand every command off at once. A
/// configuration that still has it is accepted, and nothing comes of it.
#[test]
fn a_command_is_waited_for_and_gives_its_ordinary_result() {
    let directory = tempfile::tempdir().unwrap();
    let mut work = Work::new(directory.path(), "work");
    let config = json!({"yieldAfterMs": 0});
    let mut stream = Stream::of(assembled(
        shell_tools::manifest(),
        config,
        KernelOptions {
            // Shorter than any command: a quiet wait is not a stall either.
            stall_timeout: Duration::from_millis(1),
            ..KernelOptions::default()
        },
    ));
    let started = stream.run("work", &work);
    assert_eq!(started.payload["background"], false);
    assert_eq!(
        started.payload["commandPreview"],
        json!(work.command)
            .as_str()
            .unwrap()
            .chars()
            .take(160)
            .collect::<String>()
    );
    work.release();
    let outcome = stream.outcome("work");
    assert_eq!(outcome.payload["status"], "ok");
    assert!(outcome.payload.get("continuation").is_none());
    let result = &outcome.payload["result"];
    assert_eq!(result["exit_code"], 0);
    assert_eq!(result["stdout"], "before\nafter\n");
    let events = stream.close();
    assert_eq!(endings(&events, "work").len(), 1);
    assert!(of_type(&events, ce::WAKE).is_empty());
}

#[test]
fn a_command_the_agent_puts_in_the_background_is_not_waited_for() {
    let directory = tempfile::tempdir().unwrap();
    let work = Work::new(directory.path(), "server");
    let mut stream = Stream::new(8);
    let arguments = json!({"command": work.command, "background": true});
    stream.ask("run", "server", &[], arguments);
    let started = stream.started("server");
    assert_eq!(started.payload["background"], true);
    let receipt = stream.outcome("server");
    assert_eq!(receipt.payload["result"]["background"], true);
    assert_eq!(receipt.payload["result"]["pid"], started.payload["pid"]);
    assert_eq!(receipt.causes, started.causes);
    work.up();
    stream.interrupt();
    assert!(work.survived());
    let wake = stream.until("wake", |e| e.event_type == ce::WAKE);
    assert_eq!(wake.payload["body"]["exit_code"], 0);
    let events = stream.close();
    let reader = events_reader(&events);
    assert!(Commands::recover(&reader, reader.snapshot_end())
        .unwrap()
        .waiting()
        .is_empty());
}

/// The recorded events as a ledger of their own.
fn events_reader(events: &[EventEnvelope]) -> lattice::LogReader {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("copy.jsonl");
    let lines = events
        .iter()
        .map(|e| serde_json::to_string(e).unwrap() + "\n");
    std::fs::write(&path, lines.collect::<String>()).unwrap();
    let mut types = ce::core_event_decls();
    types.extend(shell_tools::manifest().events);
    let log = EventLog::open(types, &events[0].stream, Some(path)).unwrap();
    // The reader keeps the file open.
    log.reader()
}

// ── An interrupt ────────────────────────────────────────

#[test]
fn an_interrupt_stops_every_waiting_command() {
    let directory = tempfile::tempdir().unwrap();
    let works = ["one", "two"].map(|name| Work::new(directory.path(), name));
    let mut stream = Stream::new(8);
    stream.run("one", &works[0]);
    stream.run("two", &works[1]);
    stream.interrupt();
    let partial = stream.outcome("one");
    assert_eq!(partial.payload["result"]["stdout"], "before\n");
    stream.outcome("two");
    for work in works {
        assert!(!work.survived());
    }
    let events = stream.close();
    assert_cancelled(&events, "one");
    assert_cancelled(&events, "two");
}

/// The kernel cancels what it knows to be running. A worker that has just taken
/// the next command from the queue is ahead of that knowledge: here the kernel
/// is held up while the first command ends and the second one starts, with the
/// interrupt already on its way.
#[test]
fn an_interrupt_stops_a_command_that_a_worker_took_just_before() {
    let directory = tempfile::tempdir().unwrap();
    let [mut first, second] = ["first", "second"].map(|name| Work::new(directory.path(), name));
    let mut shell = shell_tools::manifest();
    shell.concurrency = Some(1);
    let mut kernel = assembled(shell, json!({}), KernelOptions::default());
    let (go_on, held) = mpsc::channel();
    kernel.subscribe_log(move |event| {
        if event.payload["channel"] == "hold" {
            held.recv_timeout(PATIENCE).unwrap();
        }
    });
    let mut stream = Stream::of(kernel);
    stream.run("first", &first);
    let command = json!({"command": second.command});
    stream.ask("run", "second", &[], command);
    stream.until("second request", |e| e.payload["call"] == "second");
    let hold = json!({"channel": "hold"});
    stream.emit("answer", EventDraft::new(ce::EXTERNAL_INPUT, &[], hold));
    stream.driver.interrupt("ui", "interrupt").unwrap();
    first.release();
    second.up();
    go_on.send(()).unwrap();
    stream.outcome("second");
    assert!(!second.survived());
    let events = stream.close();
    assert_eq!(endings(&events, "first").len(), 1);
    assert_cancelled(&events, "second");
}

/// Neither one that queued behind the running commands, nor one a gate was
/// still holding and forwards afterwards. What is asked for later runs.
#[test]
fn a_command_that_had_not_started_does_not_start_after_the_interrupt() {
    let directory = tempfile::tempdir().unwrap();
    let marker = |name: &str| directory.path().join(name);
    let touch = |name: &str| json!({"command": format!("echo ran > '{}'", marker(name).display())});
    let work = Work::new(directory.path(), "running");
    let mut stream = Stream::new(1);
    stream.run("running", &work);
    stream.ask("run", "queued", &[], touch("queued"));
    stream.ask("held", "held", &[], touch("held"));
    let original = stream.until("held request", |e| e.payload["call"] == "held");
    stream.interrupt();
    let copy = [original.id.as_str()];
    stream.ask("run", "held", &copy, touch("held"));
    stream.ask("run", "later", &[], touch("later"));
    stream.outcome("later");
    assert!(!work.survived());
    let events = stream.close();
    for call in ["running", "queued", "held"] {
        assert_cancelled(&events, call);
    }
    assert!(!marker("queued").exists());
    assert!(!marker("held").exists());
    assert!(marker("later").exists());
    let started = of_type(&events, COMMAND_STARTED);
    let calls: Vec<_> = started.iter().map(|e| &e.payload["call"]).collect();
    assert_eq!(calls, ["running", "later"]);
}

// ── Moving a command to the background ──────────────────

/// With every worker taken by a waiting command, so that the request itself
/// cannot be delivered yet. Asked twice, and for things that are not there.
#[test]
fn a_moved_command_keeps_its_process_and_output_and_wakes_once() {
    let directory = tempfile::tempdir().unwrap();
    let [mut one, mut two] = ["one", "two"].map(|name| Work::new(directory.path(), name));
    let mut stream = Stream::new(2);
    let started = stream.run("one", &one);
    stream.run("two", &two);
    let target = started.causes[0].clone();
    stream.move_command("ev_1_unknown");
    stream.move_command(&started.id);
    stream.move_command(&target);
    stream.move_command(&target);

    let receipt = stream.outcome("one");
    assert!(receipt.payload.get("continuation").is_none());
    let result = &receipt.payload["result"];
    assert_eq!(result["background"], true);
    assert_eq!(result["job"], "one");
    assert_eq!(result["pid"], started.payload["pid"]);
    assert!(result["note"].as_str().unwrap().contains("still running"));
    let log = result["logs"]["stdout"]["path"].as_str().unwrap();
    assert_eq!(std::fs::read_to_string(log).unwrap(), "before\n");
    assert_eq!(receipt.causes, std::slice::from_ref(&target));
    let request = stream.until("request", |e| result["movedBy"] == e.id);
    assert_eq!(request.source, "ui");
    assert_eq!(request.payload["started"], target);

    // Nobody else was released by it.
    two.release();
    assert_eq!(stream.outcome("two").payload["result"]["exit_code"], 0);
    one.release();
    let wake = stream.until("wake", |e| e.event_type == ce::WAKE);
    let body = &wake.payload["body"];
    assert_eq!(body["exit_code"], 0);
    assert_eq!(body["stdout"], "before\nafter\n");
    assert_eq!(body["logs"]["stdout"]["path"], log);

    let events = stream.close();
    assert_eq!(endings(&events, "one").len(), 1);
    assert_eq!(endings(&events, "two").len(), 1);
    assert_eq!(of_type(&events, ce::WAKE).len(), 1);
    assert_eq!(of_type(&events, COMMAND_STARTED).len(), 2);
}

#[test]
fn a_moved_command_outlives_an_interrupt_and_the_stream() {
    let directory = tempfile::tempdir().unwrap();
    let work = Work::new(directory.path(), "work");
    let mut stream = Stream::new(8);
    let started = stream.run("work", &work);
    stream.move_command(&started.causes[0]);
    stream.outcome("work");
    stream.interrupt();
    let events = stream.close();
    assert_eq!(endings(&events, "work").len(), 1);
    assert!(work.survived());
}

/// The command is over before the request is recorded, although its result may
/// not be: the ordinary result it is, and the request changes nothing.
#[test]
fn a_command_that_finished_first_gives_its_result() {
    let directory = tempfile::tempdir().unwrap();
    let mut work = Work::new(directory.path(), "work");
    let mut stream = Stream::new(8);
    let started = stream.run("work", &work);
    work.release();
    exited(started.payload["pid"].as_u64().unwrap());
    stream.move_command(&started.causes[0]);
    let outcome = stream.outcome("work");
    assert_eq!(outcome.payload["result"]["exit_code"], 0);
    assert!(outcome.payload["result"].get("movedBy").is_none());
    // Too late by any measure now.
    stream.move_command(&started.causes[0]);
    let events = stream.close();
    assert_eq!(endings(&events, "work").len(), 1);
    assert!(of_type(&events, ce::WAKE).is_empty());
}

/// Wait until this child process of ours is over, and leave reaping it to
/// whoever started it.
fn exited(pid: u64) {
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let flags = libc::WEXITED | libc::WNOWAIT;
    let waited = unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, flags) };
    if waited != 0 {
        let error = std::io::Error::last_os_error();
        assert_eq!(error.raw_os_error(), Some(libc::ECHILD), "reaped already");
    }
}

/// A host may inject the request into an assembly that does not connect the two.
/// The call still ends, once.
#[test]
fn a_request_over_no_wire_still_gets_a_receipt() {
    let directory = tempfile::tempdir().unwrap();
    let work = Work::new(directory.path(), "work");
    let shell = shell_tools::manifest();
    let options = KernelOptions::default();
    let mut stream = Stream::of(assembled_without("shell.answer", shell, json!({}), options));
    let started = stream.run("work", &work);
    stream.move_command(&started.causes[0]);
    let receipt = stream.outcome("work");
    assert_eq!(receipt.payload["result"]["background"], true);
    let events = stream.close();
    assert_eq!(endings(&events, "work").len(), 1);
    assert!(work.survived());
}

/// An assembly written before the shell took interrupts does not connect them.
/// Esc must stop its commands all the same.
#[test]
fn an_interrupt_over_no_wire_still_stops_the_command() {
    let directory = tempfile::tempdir().unwrap();
    let work = Work::new(directory.path(), "work");
    let shell = shell_tools::manifest();
    let options = KernelOptions::default();
    let mut stream = Stream::of(assembled_without(
        "shell.control",
        shell,
        json!({}),
        options,
    ));
    stream.run("work", &work);
    stream.interrupt();
    stream.outcome("work");
    assert!(!work.survived());
    let events = stream.close();
    assert_cancelled(&events, "work");
}

/// Only the frontends named may ask, and the kernel stamps who did.
#[test]
fn a_request_counts_only_from_a_controller() {
    let directory = tempfile::tempdir().unwrap();
    let work = Work::new(directory.path(), "work");
    let config = json!({"controllers": ["phone"]});
    let options = KernelOptions::default();
    let mut stream = Stream::of(assembled(shell_tools::manifest(), config, options));
    let started = stream.run("work", &work);
    stream.move_command(&started.causes[0]);
    let request = json!({"channel": MOVE_CHANNEL, "started": started.causes[0]});
    let request = EventDraft::new(ce::EXTERNAL_INPUT, &[], request);
    stream.driver.inject("phone", "answer", request).unwrap();
    let receipt = stream.outcome("work");
    let asked = stream.until("request", |e| receipt.payload["result"]["movedBy"] == e.id);
    assert_eq!(asked.source, "phone");
    stream.close();
    assert!(work.survived());
}

// ── Closing, crashing, and starting again ───────────────

#[test]
fn closing_the_stream_stops_a_waiting_command() {
    for shell in [shell_tools::manifest(), process_form()] {
        let directory = tempfile::tempdir().unwrap();
        let work = Work::new(directory.path(), "work");
        let options = KernelOptions::default();
        let mut stream = Stream::of(assembled(shell, json!({}), options));
        stream.run("work", &work);
        let events = stream.close();
        assert!(!work.survived());
        assert_cancelled(&events, "work");
    }
}

#[test]
fn an_interrupt_reaches_a_shell_in_a_process_of_its_own() {
    let directory = tempfile::tempdir().unwrap();
    let work = Work::new(directory.path(), "work");
    let options = KernelOptions::default();
    let mut stream = Stream::of(assembled(process_form(), json!({}), options));
    stream.run("work", &work);
    stream.interrupt();
    stream.outcome("work");
    assert!(!work.survived());
    assert_cancelled(&stream.close(), "work");
}

/// The process that waited is gone, the way a crash takes it: no ending was
/// recorded. The next one settles the call, and neither shows the command as
/// running nor runs it again.
#[test]
fn a_command_cut_off_by_a_crash_is_neither_shown_nor_run_again() {
    let directory = tempfile::tempdir().unwrap();
    let work = Work::new(directory.path(), "work");
    let runs = directory.path().join("runs");
    let ledger = directory.path().join("stream.jsonl");
    let open = |path: &Path| {
        let options = KernelOptions {
            stream: Some("crash".into()),
            log_file: Some(path.to_path_buf()),
            ..KernelOptions::default()
        };
        Stream::of(assembled(shell_tools::manifest(), json!({}), options))
    };
    let mut stream = open(&ledger);
    let command = format!("echo run >> '{}'; {}", runs.display(), work.command);
    stream.ask("run", "work", &[], json!({"command": command}));
    stream.started("work");
    work.up();
    let reader = stream.driver.reader();
    let waiting = Commands::recover(&reader, reader.snapshot_end()).unwrap();
    assert_eq!(waiting.waiting().len(), 1);
    let left = directory.path().join("left.jsonl");
    std::fs::copy(&ledger, &left).unwrap();
    stream.close();

    let reopened = open(&left);
    let reader = reopened.driver.reader();
    let waiting = Commands::recover(&reader, reader.snapshot_end()).unwrap();
    assert!(waiting.waiting().is_empty());
    let events = reopened.close();
    let endings = endings(&events, "work");
    assert_eq!(endings.len(), 1);
    assert_eq!(endings[0].event_type, ce::INTERRUPTED);
    assert_eq!(endings[0].payload["by"], "restart");
    assert_eq!(of_type(&events, COMMAND_STARTED).len(), 1);
    assert_eq!(std::fs::read_to_string(&runs).unwrap(), "run\n");
}

/// The daemon's streams take their commands from a queue that is not read
/// while a turn runs, so a stop has to go past it.
#[test]
fn stopping_the_daemon_does_not_wait_for_a_command() {
    let directory = tempfile::tempdir().unwrap();
    let mut work = Work::new(directory.path(), "work");
    let command = work.command.clone();
    let socket = directory.path().join("daemon.sock");
    let daemon = Daemon::serve(&socket, move || {
        StreamHost::new([("chat".to_string(), chat(&command))].into())
    })
    .unwrap();
    let mut client = std::os::unix::net::UnixStream::connect(&socket).unwrap();
    for message in [
        ClientMessage::Attach {
            stream: "main".into(),
            template: None,
            derive_from: None,
            capabilities: vec![],
        },
        ClientMessage::SendText {
            stream: "main".into(),
            text: "go".into(),
        },
    ] {
        writeln!(client, "{}", serde_json::to_string(&message).unwrap()).unwrap();
    }
    work.up();
    let stopped = std::thread::spawn(move || daemon.stop());
    let ended = work.said.recv_timeout(PATIENCE);
    // Let a command that nobody stopped finish, so that the daemon can too.
    work.release();
    stopped.join().unwrap();
    assert_eq!(ended, Err(mpsc::RecvTimeoutError::Disconnected));
}

/// A conversation whose model runs `command` once.
fn chat(command: &str) -> StreamTemplate {
    let script = json!({"script": [
        {"status": "ok", "toolCalls": [
            {"id": "work", "tool": "Run", "arguments": {"command": command}}]},
        {"status": "ok", "text": "done"},
    ]});
    let mut factories: HashMap<String, Factory> = HashMap::new();
    factories.insert(
        silent_ui::NAME.into(),
        Box::new(|_| Box::new(silent_ui::SilentUi::new(Arc::new(Mutex::new(Vec::new()))))),
    );
    factories.insert(
        minimal_loop::NAME.into(),
        Box::new(|c| Box::new(minimal_loop::MinimalLoop::from_config(c))),
    );
    factories.insert(
        scripted_model::NAME.into(),
        Box::new(|c| Box::new(scripted_model::ScriptedModel::from_config(c))),
    );
    factories.insert(
        shell_tools::NAME.into(),
        Box::new(|c| Box::new(shell_tools::ShellTools::from_config(c))),
    );
    StreamTemplate {
        registry: [
            (silent_ui::NAME.into(), silent_ui::manifest()),
            (minimal_loop::NAME.into(), minimal_loop::manifest()),
            (scripted_model::NAME.into(), scripted_model::manifest()),
            (shell_tools::NAME.into(), shell_tools::manifest()),
        ]
        .into(),
        factories,
        assembly: AssemblyManifest {
            instances: [
                ("ui".into(), ComponentInstance::new(silent_ui::NAME, None)),
                (
                    "loop".into(),
                    ComponentInstance::new(minimal_loop::NAME, None),
                ),
                (
                    "model".into(),
                    ComponentInstance::new(scripted_model::NAME, Some(script)),
                ),
                (
                    "shell".into(),
                    ComponentInstance::new(shell_tools::NAME, None),
                ),
            ]
            .into(),
            wires: vec![
                Wire::new("ui.user", "loop.input"),
                Wire::new("loop.ask", "model.request"),
                Wire::new("model.result", "loop.model"),
                Wire::new("loop.run", "shell.execute"),
                Wire::new("shell.outcome", "loop.tools"),
                Wire::new("shell.wake", "loop.input"),
                Wire::new("loop.out", "ui.display"),
            ],
        },
    }
}

// ── The assembly people run ─────────────────────────────

/// Through the session, with every gate in place. A line typed while the
/// command is waited for reaches the model as soon as the command is moved.
#[test]
fn the_standard_assembly_moves_and_interrupts_commands() {
    if own_home::ran_in_own_home() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let [moved, stopped] = ["moved", "stopped"].map(|name| Work::new(directory.path(), name));
    let run = |id: &str, work: &Work| {
        json!({"status": "ok", "toolCalls": [
            {"id": id, "tool": "Run", "arguments": {"command": work.command}}]})
    };
    let script = json!({"script": [
        run("moved", &moved),
        {"status": "ok", "text": "went on"},
        {"status": "ok", "text": "saw it finish"},
        run("stopped", &stopped),
        {"status": "ok", "text": "was told"},
    ]});
    let cfg = PresetConfig {
        adapter: "scripted".into(),
        model: "scripted".into(),
        base_url: String::new(),
        key_env: String::new(),
        workspace: Some(directory.path().display().to_string()),
        context_window: 64_000,
        usage_input_field: "input_tokens".into(),
        profile: None,
        entry_id: None,
        catalog_problems: Vec::new(),
        system: "test".into(),
        scripted: Some(script),
        thinking: None,
        overlay: None,
        assembly: None,
        mcp: None,
    };
    let session = Session::spawn("ui", move |renders| {
        let (registry, mut factories, assembly) = preset::standard(&cfg).unwrap();
        let options = KernelOptions::default();
        let mut kernel = Kernel::start(&assembly, &registry, &mut factories, options)?;
        kernel.subscribe_log(move |event| {
            let _ = renders.send(RenderEvent::Appended(Box::new(event.clone())));
        });
        Ok(kernel)
    })
    .unwrap();
    let until = |what: &str, like: &dyn Fn(&EventEnvelope) -> bool| -> EventEnvelope {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match session.next_render_timeout(left) {
                Ok(RenderEvent::Appended(event)) if like(&event) => return *event,
                Ok(_) => {}
                Err(error) => panic!("no {what}: {error}"),
            }
        }
    };
    let said = |text: &'static str| {
        move |e: &EventEnvelope| e.event_type == ce::OUTPUT_REPLY && e.payload["text"] == text
    };
    let kind = |kind: &'static str| move |e: &EventEnvelope| e.event_type == kind;

    session.set_permission(true).unwrap();
    session.send_text("run it");
    let started = until("command", &kind(COMMAND_STARTED));
    moved.up();
    session.send_text("and this meanwhile");
    let typed = until("typed line", &|e| {
        e.payload["text"] == "and this meanwhile" && !e.causes.is_empty()
    });
    session.move_to_background(&started.causes[0]).unwrap();
    let receipt = until("receipt", &kind(ce::TOOL_EXEC_COMPLETED));
    assert_eq!(receipt.payload["result"]["background"], true);
    let asked = until("next question", &|e| {
        e.event_type == ce::MODEL_CALL_STARTED && e.source == "loop"
    });
    assert!(asked.causes.contains(&receipt.id));
    assert!(asked.causes.contains(&typed.id));
    until("reply", &said("went on"));
    assert!(moved.survived());
    until("reply to the wake", &said("saw it finish"));

    session.send_text("run the other");
    until("command", &kind(COMMAND_STARTED));
    stopped.up();
    session.interrupt();
    let outcome = until("outcome", &kind(ce::TOOL_EXEC_COMPLETED));
    assert_eq!(outcome.payload["status"], "cancelled");
    assert!(!stopped.survived());
    until("reply after the interrupt", &said("was told"));
    let log = session.finish_shutdown().unwrap().log;
    let events = log.replay(1).unwrap();
    assert_eq!(of_type(&events, ce::ERROR).len(), 0);
    assert_eq!(endings(&events, "moved").len(), 1);
    assert_cancelled(&events, "stopped");
}

/// A session says no rather than leave a request on the ledger that nobody can
/// answer for.
#[test]
fn a_session_without_the_wire_refuses_to_move_a_command() {
    let session = Session::spawn("ui", |_| {
        let mut template = chat("true");
        let options = KernelOptions::default();
        let (assembly, registry) = (template.assembly, template.registry);
        Kernel::start(&assembly, &registry, &mut template.factories, options)
    })
    .unwrap();
    assert!(session.move_to_background("ev_1").is_err());
    let log = session.finish_shutdown().unwrap().log;
    let asked = |e: &EventEnvelope| e.event_type == ce::EXTERNAL_INPUT;
    assert!(!log.replay(1).unwrap().iter().any(asked));
}

// ── Nobody there ────────────────────────────────────────

fn unattended() -> Stream {
    Stream::of(assembled(
        shell_tools::manifest(),
        json!({"unattended": true}),
        KernelOptions::default(),
    ))
}

/// The run ends with its answer, so there is no later turn to wake.
#[test]
fn an_unattended_run_has_no_background() {
    let directory = tempfile::tempdir().unwrap();
    let made = directory.path().join("made");
    let mut stream = unattended();
    let command = format!("touch '{}'", made.display());
    let arguments = json!({"command": command, "background": true});
    stream.ask("run", "server", &[], arguments);
    let refused = stream.outcome("server").payload;
    assert_eq!(refused["status"], "error");
    assert_eq!(refused["error"]["code"], "tool.bad_arguments");

    // Nor can anybody move a command there
    let mut work = Work::new(directory.path(), "work");
    let started = stream.run("work", &work);
    stream.move_command(&started.causes[0]);
    work.release();
    let outcome = stream.outcome("work").payload;
    assert_eq!(outcome["result"]["exit_code"], 0, "{outcome}");

    let events = stream.close();
    assert_eq!(of_type(&events, COMMAND_STARTED).len(), 1);
    assert!(of_type(&events, ce::WAKE).is_empty());
    assert!(!made.exists());
}

/// The input of a script may be a pipe that nobody closes, and it is not meant
/// for the commands.
#[test]
fn an_unattended_command_reads_an_empty_input() {
    const CHILD: &str = "LATTICE_OPEN_INPUT_TEST";
    let name = "an_unattended_command_reads_an_empty_input";
    if std::env::var_os(CHILD).is_none() {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name])
            .env(CHILD, "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        input.write_all(b"meant for the task\n").unwrap();
        // Kept open until the child has finished
        let mut said = String::new();
        std::io::Read::read_to_string(&mut child.stdout.take().unwrap(), &mut said).unwrap();
        assert!(child.wait().unwrap().success(), "{said}");
        assert!(said.contains("1 passed"), "{said}");
        drop(input);
        return;
    }
    let mut stream = unattended();
    stream.ask("run", "cat", &[], json!({"command": "cat; echo end"}));
    let outcome = stream.outcome("cat").payload;
    assert_eq!(outcome["result"]["stdout"], "end\n");
    stream.close();
}

/// A server started with `&` is there for the commands after it, and gone with
/// the run.
#[test]
fn what_an_unattended_command_leaves_running_ends_with_the_run() {
    let directory = tempfile::tempdir().unwrap();
    let work = Work::new(directory.path(), "server");
    let mut stream = unattended();
    // The braces give all of it to the background, in the command's own group
    let command = format!("{{ {}; }} & echo started", work.command);
    stream.ask("run", "server", &[], json!({"command": command}));
    assert_eq!(stream.outcome("server").payload["result"]["exit_code"], 0);
    work.up();
    stream.ask("run", "next", &[], json!({"command": "true"}));
    stream.outcome("next");
    // Not gone, which would close the pipe
    assert_eq!(work.said.try_recv(), Err(mpsc::TryRecvError::Empty));
    stream.close();
    assert!(!work.survived());
}

/// With a person there, such a process has always been theirs to stop.
#[test]
fn what_a_command_leaves_running_otherwise_stays() {
    let directory = tempfile::tempdir().unwrap();
    let work = Work::new(directory.path(), "server");
    let mut stream = Stream::new(1);
    let command = format!("{{ {}; }} & echo started", work.command);
    stream.ask("run", "server", &[], json!({"command": command}));
    stream.outcome("server");
    work.up();
    stream.close();
    assert!(work.survived());
}
