//! A ledger that can no longer be written ends its own kernel, and only that
//! one: nothing unrecorded goes on, and the rest of the process does.
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use lattice::core_events as ce;
use lattice::kernel::host::KernelError;
use lattice::{
    AssemblyManifest, AuditViolation, Component, ComponentInstance, ComponentManifest, Ctx,
    EventDraft, EventEnvelope, EventLog, Factory, Kernel, KernelOptions, PortDecl, RenderEvent,
    RuntimeKind, Session, StreamHost, StreamTemplate, Wire,
};
use serde_json::{json, Value};

/// Answers every message; "hold" waits until it is told to stop.
struct Echo {
    holding: Option<mpsc::Sender<()>>,
    handled: Arc<Mutex<Vec<String>>>,
}
impl Component for Echo {
    fn handle(&mut self, _: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        let text = event.payload["text"].as_str().unwrap().to_string();
        self.handled.lock().unwrap().push(text.clone());
        if text == "hold" {
            self.holding.take().unwrap().send(()).unwrap();
            while !ctx.cancelled() {
                std::thread::sleep(Duration::from_millis(1));
            }
            self.handled.lock().unwrap().push("cancelled".into());
        }
        ctx.emit(
            "out",
            EventDraft::new(ce::OUTPUT_REPLY, &[&event.id], json!({"text": text})),
        );
    }
}

fn manifest(name: &str, inputs: Vec<PortDecl>, outputs: Vec<PortDecl>) -> ComponentManifest {
    ComponentManifest {
        name: name.into(),
        version: "0.0.0".into(),
        runtime: RuntimeKind::Inproc,
        entry: format!("builtin:{name}"),
        inputs,
        outputs,
        events: vec![],
        default_wiring: vec![],
        capabilities: None,
        implements: vec![],
        tools: vec![],
        prompt: None,
        handle_timeout_ms: None,
        ..Default::default()
    }
}

struct Quiet;
impl Component for Quiet {
    fn handle(&mut self, _: &str, _: &EventEnvelope, _: &mut Ctx) {}
}

fn template(holding: Option<mpsc::Sender<()>>, handled: Arc<Mutex<Vec<String>>>) -> StreamTemplate {
    let mut holding = Some(holding);
    let mut factories: HashMap<String, Factory> = HashMap::new();
    factories.insert("ui".into(), Box::new(|_| Box::new(Quiet)));
    factories.insert(
        "echo".into(),
        Box::new(move |_| {
            Box::new(Echo {
                holding: holding.take().flatten(),
                handled: Arc::clone(&handled),
            })
        }),
    );
    StreamTemplate {
        registry: [
            manifest(
                "ui",
                vec![PortDecl::new("display", &[ce::OUTPUT_REPLY])],
                vec![PortDecl::new("user", &[ce::USER_MESSAGE])],
            ),
            manifest(
                "echo",
                vec![PortDecl::new("in", &[ce::USER_MESSAGE])],
                vec![PortDecl::new("out", &[ce::OUTPUT_REPLY])],
            ),
        ]
        .into_iter()
        .map(|manifest| (manifest.name.clone(), manifest))
        .collect(),
        factories,
        assembly: AssemblyManifest {
            instances: ["ui", "echo"]
                .map(|name| (name.into(), ComponentInstance::new(name, None)))
                .into(),
            wires: vec![
                Wire::new("ui.user", "echo.in"),
                Wire::new("echo.out", "ui.display"),
            ],
        },
    }
}

fn open(ledger: &Path, mut template: StreamTemplate) -> Result<Kernel, KernelError> {
    Kernel::start(
        &template.assembly,
        &template.registry,
        &mut template.factories,
        KernelOptions {
            stream: Some("fixture".into()),
            log_file: Some(ledger.into()),
            ..Default::default()
        },
    )
}

fn message(text: &str) -> EventDraft {
    EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": text}))
}

fn say(kernel: &mut Kernel, text: &str) -> Result<(), KernelError> {
    kernel.injector("ui").emit("user", message(text));
    kernel.run_until_quiescent()
}

/// Leave the start of a record at the end of the file the ledger appends to, as
/// a write cut short would. The next append notices and fails.
fn break_ledger(ledger: &Path) -> PathBuf {
    let active = std::fs::read_dir(ledger)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|kind| kind == "jsonl"))
        .max()
        .unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&active)
        .unwrap()
        .write_all(b"{")
        .unwrap();
    active
}

fn assert_ledger_error(outcome: Result<(), KernelError>) {
    let error = outcome.unwrap_err();
    assert!(matches!(error, KernelError::Ledger(_)), "{error:?}");
    assert!(error.to_string().starts_with("cannot write the ledger: "));
}

#[test]
fn a_failed_write_ends_that_kernel_and_no_other() {
    let temp = tempfile::tempdir().unwrap();
    let (broken_at, healthy_at) = (
        temp.path().join("broken.ledger"),
        temp.path().join("healthy.ledger"),
    );
    let handled = Arc::new(Mutex::new(Vec::new()));
    let mut broken = open(&broken_at, template(None, Arc::clone(&handled))).unwrap();
    let mut healthy = open(&healthy_at, template(None, Arc::default())).unwrap();
    say(&mut broken, "one").unwrap();
    say(&mut healthy, "one").unwrap();
    let recorded = broken.log().replay(1).unwrap();

    break_ledger(&broken_at);
    assert_ledger_error(say(&mut broken, "two"));
    // The failure is final, and says the same thing every time.
    assert_ledger_error(broken.run_until_quiescent());
    assert_ledger_error(say(&mut broken, "three"));
    assert_eq!(
        *handled.lock().unwrap(),
        ["one"],
        "nothing unrecorded was delivered"
    );
    assert!(broken
        .uninstall("echo", "test", &[])
        .unwrap_err()
        .contains("cannot write the ledger"));
    assert!(broken
        .replace("echo", "echo", None, "test", &[])
        .unwrap_err()
        .contains("cannot write the ledger"));
    assert!(broken.assembly().instances.contains_key("echo"));
    // What was recorded can still be read.
    let ids = |events: &[EventEnvelope]| events.iter().map(|e| e.id.clone()).collect::<Vec<_>>();
    assert_eq!(ids(&broken.log().replay(1).unwrap()), ids(&recorded));

    say(&mut healthy, "two").unwrap();
    assert_eq!(
        healthy
            .shutdown()
            .replay(1)
            .unwrap()
            .iter()
            .filter(|e| e.event_type == ce::OUTPUT_REPLY)
            .count(),
        2
    );

    // Closing works, and opening it again picks up where the record ends.
    drop(broken.shutdown());
    let mut reopened = open(&broken_at, template(None, Arc::default())).unwrap();
    let events = reopened.log().replay(1).unwrap();
    assert_eq!(ids(&events[..recorded.len()]), ids(&recorded));
    assert_eq!(events.len(), recorded.len() + 1, "only its own reopening");
    say(&mut reopened, "four").unwrap();
    reopened.shutdown();
}

/// Get `hold` in progress and `queued` recorded behind it, then fail the next
/// write. Returns once the kernel has given up and closed.
fn fail_while_one_is_held_and_one_queued(
    mut kernel: Kernel,
    ledger: &Path,
    held: impl FnOnce(),
) -> EventLog {
    let injector = kernel.injector("ui");
    let reader = kernel.log().reader();
    let running = std::thread::spawn(move || {
        let outcome = say(&mut kernel, "hold");
        (kernel, outcome)
    });
    held();
    let before = reader.len();
    injector.emit("user", message("queued"));
    let deadline = Instant::now() + Duration::from_secs(10);
    while reader.len() == before {
        assert!(
            Instant::now() < deadline,
            "the queued message was never recorded"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    break_ledger(ledger);
    injector.emit("user", message("fails to record"));
    let (kernel, outcome) = running.join().unwrap();
    assert_ledger_error(outcome);
    // Shutting down joins the component, so all it will ever do is done.
    kernel.shutdown()
}

#[test]
fn work_in_progress_is_cancelled_and_queued_work_never_starts() {
    let temp = tempfile::tempdir().unwrap();
    let ledger = temp.path().join("stream.ledger");
    let (holding, held) = mpsc::channel();
    let handled = Arc::new(Mutex::new(Vec::new()));
    let kernel = open(&ledger, template(Some(holding), Arc::clone(&handled))).unwrap();
    let log = fail_while_one_is_held_and_one_queued(kernel, &ledger, || {
        held.recv_timeout(Duration::from_secs(10)).unwrap()
    });
    assert_eq!(*handled.lock().unwrap(), ["hold", "cancelled"]);
    assert!(!log
        .replay(1)
        .unwrap()
        .iter()
        .any(|e| e.event_type == ce::OUTPUT_REPLY));
}

/// The same for a component in its own process, which is where the queue is
/// easiest to forget: the bridge, not the component, decides what is sent.
#[cfg(unix)]
#[test]
fn a_component_process_is_not_sent_queued_work() {
    let temp = tempfile::tempdir().unwrap();
    let ledger = temp.path().join("stream.ledger");
    let seen = temp.path().join("seen");
    let script = temp.path().join("echo.py");
    std::fs::write(
        &script,
        r#"import json, sys
for line in sys.stdin:
    message = json.loads(line)
    if "deliver" in message:
        with open(sys.argv[1], "a") as seen:
            seen.write(message["deliver"]["event"]["payload"]["text"] + "\n")
    elif "cancel" in message:
        print(json.dumps({"processed": True}), flush=True)
    elif "stop" in message:
        break
"#,
    )
    .unwrap();
    let mut template = template(None, Arc::default());
    let echo = template.registry.get_mut("echo").unwrap();
    echo.runtime = RuntimeKind::Process;
    echo.entry = format!("python3 {} {}", script.display(), seen.display());
    let kernel = open(&ledger, template).unwrap();
    fail_while_one_is_held_and_one_queued(kernel, &ledger, || {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !seen.exists() {
            assert!(Instant::now() < deadline, "the component never started");
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    assert_eq!(std::fs::read_to_string(&seen).unwrap(), "hold\n");
}

#[test]
fn a_stop_that_cannot_be_recorded_is_an_error_not_a_panic() {
    let temp = tempfile::tempdir().unwrap();
    let ledger = temp.path().join("stream.ledger");
    let mut kernel = open(&ledger, template(None, Arc::default())).unwrap();
    break_ledger(&ledger);
    kernel.stop_handle().request("closing".into(), None);
    assert_ledger_error(kernel.run_until_quiescent());
    assert!(
        !kernel.is_stopping(),
        "a stop nobody recorded did not happen"
    );
    kernel.drain_stopped_inputs();
    kernel.shutdown();
}

#[test]
fn a_removal_that_cannot_be_recorded_is_reported() {
    let temp = tempfile::tempdir().unwrap();
    let ledger = temp.path().join("stream.ledger");
    let mut kernel = open(&ledger, template(None, Arc::default())).unwrap();
    break_ledger(&ledger);
    assert!(kernel
        .uninstall("echo", "test", &[])
        .unwrap_err()
        .contains("cannot write the ledger"));
    assert_ledger_error(kernel.run_until_quiescent());
}

#[test]
fn one_failed_stream_does_not_hold_back_the_others() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().to_path_buf();
    let mut host = StreamHost::new([("echo".to_string(), template(None, Arc::default()))].into())
        .with_ledger_path(move |stream| Some(root.join(format!("{stream}.ledger"))));
    // Two broken ones, so that whichever the host runs first, the other shows
    // whether it went on.
    let streams = [("a", true), ("b", false), ("c", true), ("d", false)];
    for (stream, healthy) in streams {
        host.open(stream, "echo").unwrap();
        if !healthy {
            break_ledger(&temp.path().join(format!("{stream}.ledger")));
        }
        host.injector(stream, "ui")
            .unwrap()
            .emit("user", message("hello"));
    }
    assert_ledger_error(host.run_all());
    for (stream, healthy) in streams {
        let log = host.kernel(stream).unwrap().log();
        assert_eq!(log.write_failure().is_none(), healthy, "{stream} was run");
        assert_eq!(
            log.replay(1)
                .unwrap()
                .iter()
                .any(|e| e.event_type == ce::OUTPUT_REPLY),
            healthy,
            "{stream}"
        );
    }
}

#[test]
fn a_session_reports_the_failure_and_closes() {
    let temp = tempfile::tempdir().unwrap();
    let ledger = temp.path().join("stream.ledger");
    let at = ledger.clone();
    let session = Session::spawn("ui", move |render| {
        let mut kernel = open(&at, template(None, Arc::default()))?;
        kernel.subscribe_log(move |event| {
            let _ = render.send(RenderEvent::Appended(Box::new(event.clone())));
        });
        Ok(kernel)
    })
    .unwrap();
    break_ledger(&ledger);
    session.send_text("hello");
    let said = session
        .next_render_timeout(Duration::from_secs(10))
        .unwrap();
    let RenderEvent::LedgerFailed(message) = said else {
        panic!("expected the failure and nothing before it, got {said:?}");
    };
    assert!(
        message.starts_with("cannot write the ledger: "),
        "{message}"
    );
    let closed = session.finish_shutdown().unwrap();
    assert!(closed.log.write_failure().is_some());
}

#[test]
fn both_ledger_formats_refuse_everything_after_a_failed_append() {
    for segmented in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let path = temp
            .path()
            .join(if segmented { "s.ledger" } else { "s.jsonl" });
        if !segmented {
            std::fs::write(&path, b"").unwrap();
        }
        let mut log = EventLog::open(ce::core_event_decls(), "s", Some(path.clone())).unwrap();
        log.append(message("one"), "ui").unwrap();
        assert!(log.write_failure().is_none());
        let file = if segmented {
            break_ledger(&path)
        } else {
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap();
            file.write_all(b"{").unwrap();
            path.clone()
        };
        let failed = log.append(message("two"), "ui").unwrap_err();
        assert!(matches!(failed, AuditViolation::LedgerWrite(_)), "{failed}");
        // Repairing the file does not bring this handle back.
        let length = std::fs::metadata(&file).unwrap().len();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&file)
            .unwrap()
            .set_len(length - 1)
            .unwrap();
        let again = log.append(message("three"), "ui").unwrap_err();
        assert_eq!(again.to_string(), failed.to_string());
        assert_eq!(log.len(), 1);
        drop(log);
        let mut log = EventLog::open(ce::core_event_decls(), "s", Some(path)).unwrap();
        log.append(message("four"), "ui").unwrap();
        let texts: Vec<Value> = log
            .replay(1)
            .unwrap()
            .iter()
            .map(|e| e.payload["text"].clone())
            .collect();
        assert_eq!(texts, ["one", "four"]);
    }
}
