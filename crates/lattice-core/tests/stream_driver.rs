//! Streams that run themselves: many at once, interrupted, stopped, and ended
//! by a ledger that can no longer be written.
use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::sync::{mpsc, Arc, Barrier};
use std::time::Duration;

use lattice_core::{core_events as ce, *};
use serde_json::{json, Value};

const LONG: Duration = Duration::from_secs(10);

struct Quiet;
impl Component for Quiet {
    fn handle(&mut self, _: &str, _: &EventEnvelope, _: &mut Ctx) {}
}

/// Answers with the text it was given. Some texts make it do something first.
struct Model {
    meet: Option<Arc<Barrier>>,
}
impl Component for Model {
    fn handle(&mut self, port: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        if port != "request" {
            return;
        }
        let asked = event.payload["input"]["parts"].as_array().unwrap().len();
        let said = ctx
            .log()
            .scan_back_types(&[ce::USER_MESSAGE], |event, _| {
                Ok(event.payload["text"].as_str().map(str::to_string))
            })
            .unwrap()
            .unwrap();
        let mut answer = json!({"status": "ok", "text": said, "parts": asked});
        match said.as_str() {
            "meet" => {
                self.meet.as_ref().unwrap().wait();
            }
            "notice" => ctx.notify(json!({"fragment": "not"})),
            "hold" => {
                ctx.notify(json!({"holding": true}));
                while !ctx.cancelled() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                answer["status"] = json!("cancelled");
            }
            // Deaf to cancellation, until the test lets go.
            "ignore" => {
                ctx.notify(json!({"holding": true}));
                self.meet.as_ref().unwrap().wait();
            }
            "flood" => {
                for _ in 0..200 {
                    ctx.emit("chatter", EventDraft::new("model.chatter", &[], json!({})));
                }
            }
            "later" => {
                let injector = ctx.injector();
                std::thread::spawn(move || {
                    injector.emit(
                        "wake",
                        EventDraft::new(
                            ce::WAKE,
                            &[],
                            json!({"source": "model", "summary": "done"}),
                        ),
                    );
                });
            }
            _ => {}
        }
        ctx.emit(
            "result",
            EventDraft::new(ce::MODEL_CALL_COMPLETED, &[&event.id], answer),
        );
    }
}

fn spawn_with(meet: Option<Arc<Barrier>>, options: KernelOptions) -> StreamDriver {
    let part = |name: &str, inputs, outputs| ComponentManifest {
        name: name.into(),
        version: "0".into(),
        entry: format!("builtin:{name}"),
        inputs,
        outputs,
        ..Default::default()
    };
    let mut registry: HashMap<_, _> = [
        part(
            "ui",
            vec![],
            vec![PortDecl::new("user", &[ce::USER_MESSAGE])],
        ),
        part(
            "button",
            vec![],
            vec![PortDecl::new("pressed", &[ce::INTERRUPTED])],
        ),
        part(
            "model",
            vec![
                PortDecl::new("request", &[ce::MODEL_CALL_STARTED]),
                PortDecl::new("control", &[ce::INTERRUPTED]),
            ],
            vec![
                PortDecl::new("result", &[ce::MODEL_CALL_COMPLETED]),
                PortDecl::new("wake", &[ce::WAKE]),
                PortDecl::new("chatter", &["model.chatter"]),
            ],
        ),
        minimal_loop::manifest(),
        // It has an output port for interruptions of its own.
        context_gate::manifest(),
    ]
    .into_iter()
    .map(|manifest| (manifest.name.clone(), manifest))
    .collect();
    registry.get_mut("model").unwrap().events = vec![EventTypeDecl::new(
        "model.chatter",
        "Something nobody listens to",
    )];
    let mut factories: HashMap<String, Factory> = HashMap::new();
    factories.insert("ui".into(), Box::new(|_| Box::new(Quiet)));
    factories.insert("button".into(), Box::new(|_| Box::new(Quiet)));
    factories.insert(
        "model".into(),
        Box::new(move |_| Box::new(Model { meet: meet.clone() })),
    );
    factories.insert(
        minimal_loop::NAME.into(),
        Box::new(|config| Box::new(minimal_loop::MinimalLoop::from_config(config))),
    );
    factories.insert(
        context_gate::NAME.into(),
        Box::new(|config| Box::new(context_gate::ContextGate::from_config(config))),
    );
    let instances = [
        ("ui", "ui"),
        ("button", "button"),
        ("model", "model"),
        ("loop", minimal_loop::NAME),
        ("gate", context_gate::NAME),
    ];
    let wires = vec![
        Wire::new("ui.user", "loop.input"),
        Wire::new("loop.ask", "gate.ask"),
        Wire::new("gate.forward", "model.request"),
        Wire::new("model.result", "loop.model"),
        Wire::new("model.wake", "loop.input"),
        Wire::new("button.pressed", "model.control"),
    ];
    let assembly = AssemblyManifest {
        instances: instances
            .into_iter()
            .map(|(id, component)| (id.into(), ComponentInstance::new(component, None)))
            .collect(),
        wires,
    };
    StreamDriver::spawn(Kernel::start(&assembly, &registry, &mut factories, options).unwrap())
}

fn on_disk(ledger: &Path) -> KernelOptions {
    KernelOptions {
        stream: Some("fixture".into()),
        log_file: Some(ledger.into()),
        ..Default::default()
    }
}

fn spawn() -> StreamDriver {
    spawn_with(None, KernelOptions::default())
}

fn say(driver: &StreamDriver, text: &str) -> Result<(), DriverError> {
    driver.inject(
        "ui",
        "user",
        EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": text})),
    )
}

/// The reply of the turn that `end` closes.
fn reply(driver: &StreamDriver, end: &EventEnvelope) -> Value {
    driver
        .reader()
        .scan_back_types(&[ce::OUTPUT_REPLY], |event, _| {
            Ok((event.causes == end.causes).then(|| event.payload.clone()))
        })
        .unwrap()
        .unwrap()
}

/// Wait for the model to report that it is holding.
fn until_holding(events: &mpsc::Receiver<DriverEvent>) {
    loop {
        if let DriverEvent::Notice { payload, .. } = events.recv_timeout(LONG).unwrap() {
            assert_eq!(payload["holding"], true);
            return;
        }
    }
}

fn break_ledger(ledger: &Path) {
    let active = std::fs::read_dir(ledger)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|kind| kind == "jsonl"))
        .max()
        .unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(active)
        .unwrap()
        .write_all(b"{")
        .unwrap();
}

#[test]
fn an_injected_message_runs_a_turn_that_can_be_waited_for() {
    let driver = spawn();
    let mut after = driver.reader().snapshot_end();
    for text in ["one", "two"] {
        say(&driver, text).unwrap();
        let end = driver.wait_turn(after, LONG).unwrap();
        assert_eq!(end.event_type, ce::TURN_COMPLETED);
        assert!(end.seq > after);
        assert_eq!(reply(&driver, &end)["text"], text);
        after = end.seq;
    }
    // A turn that is long over is found just as well, and it is the first one.
    let first = driver.wait_turn(0, Duration::ZERO).unwrap();
    assert_eq!(reply(&driver, &first)["text"], "one");
    assert_eq!(
        driver
            .wait_turn(after, Duration::from_millis(20))
            .unwrap_err(),
        DriverError::TimedOut
    );
    assert_eq!(driver.ended(), None);
}

#[test]
fn streams_run_at_the_same_time() {
    // Each model waits inside its call until all of them are in theirs.
    let meet = Arc::new(Barrier::new(4));
    let drivers: Vec<_> = (0..4)
        .map(|_| spawn_with(Some(Arc::clone(&meet)), KernelOptions::default()))
        .collect();
    for driver in &drivers {
        say(driver, "meet").unwrap();
    }
    for driver in &drivers {
        let end = driver.wait_turn(0, LONG).unwrap();
        assert_eq!(reply(driver, &end)["text"], "meet");
    }
}

#[test]
fn subscribers_get_everything_in_order_and_may_leave() {
    let driver = spawn();
    let opened = driver.reader().snapshot_end();
    let events = driver.subscribe();
    drop(driver.subscribe());
    say(&driver, "notice").unwrap();
    driver.wait_turn(opened, LONG).unwrap();
    let recorded = driver.stop().unwrap().replay(opened + 1).unwrap();
    let (mut seen, mut notices, mut ended) = (Vec::new(), Vec::new(), None);
    for event in &events {
        assert!(ended.is_none(), "nothing follows the end");
        match event {
            DriverEvent::Appended(event) => seen.push(event.id.clone()),
            DriverEvent::Notice {
                source, payload, ..
            } => notices.push((source, payload, seen.len())),
            DriverEvent::Ended(end) => ended = Some(end),
            other => panic!("{other:?}"),
        }
    }
    let ids: Vec<_> = recorded.iter().map(|event| event.id.clone()).collect();
    assert_eq!(seen, ids);
    assert_eq!(ended, Some(DriverEnd::Stopped));
    let (source, payload, at) = &notices[0];
    assert_eq!(
        (source.as_str(), payload),
        ("model", &json!({"fragment": "not"}))
    );
    let asked = recorded
        .iter()
        .position(|event| event.event_type == ce::MODEL_CALL_STARTED)
        .unwrap();
    assert!(*at > asked, "after the call it belongs to");
}

#[test]
fn background_work_wakes_an_idle_stream() {
    let driver = spawn();
    say(&driver, "later").unwrap();
    let first = driver.wait_turn(0, LONG).unwrap();
    let second = driver.wait_turn(first.seq, LONG).unwrap();
    let log = driver.stop().unwrap();
    let wake = log
        .replay(1)
        .unwrap()
        .into_iter()
        .find(|event| event.event_type == ce::WAKE)
        .unwrap();
    assert!(wake.seq < second.seq);
}

#[test]
fn an_interrupt_ends_the_turn_and_not_the_stream() {
    let driver = spawn();
    let events = driver.subscribe();
    say(&driver, "hold").unwrap();
    until_holding(&events);
    driver.interrupt("button", "pressed").unwrap();
    let end = driver.wait_turn(0, LONG).unwrap();
    assert_eq!(reply(&driver, &end)["cancelled"], true);
    let who = driver
        .reader()
        .scan_back_types(&[ce::INTERRUPTED], |event, _| {
            Ok(Some(event.source.clone()))
        })
        .unwrap();
    assert_eq!(who.as_deref(), Some("button"));
    say(&driver, "still here").unwrap();
    let end = driver.wait_turn(end.seq, LONG).unwrap();
    assert_eq!(reply(&driver, &end)["text"], "still here");
}

#[test]
fn stopping_settles_work_in_progress_and_returns_the_ledger() {
    let temp = tempfile::tempdir().unwrap();
    let ledger = temp.path().join("stream.ledger");
    // The model hears nothing until the test joins it, so only the kernel can
    // give its call an ending.
    let release = Arc::new(Barrier::new(2));
    let driver = spawn_with(
        Some(Arc::clone(&release)),
        KernelOptions {
            grace_period: Duration::from_millis(10),
            shutdown_timeout: Duration::from_millis(10),
            ..on_disk(&ledger)
        },
    );
    let events = driver.subscribe();
    say(&driver, "ignore").unwrap();
    until_holding(&events);
    let log = driver.stop().unwrap();
    let recorded = log.replay(1).unwrap();
    let calls: Vec<_> = recorded
        .iter()
        .filter(|event| event.event_type == ce::MODEL_CALL_STARTED)
        .collect();
    assert_eq!(calls.len(), 2, "the loop's, and the gate's copy");
    assert!(ce::has_outcome(&recorded, &calls[1].id));
    assert!(!recorded
        .iter()
        .any(|event| event.event_type == ce::MODEL_CALL_COMPLETED));
    // Subscribers saw the settlement too, and then the end.
    let told: Vec<_> = events.iter().collect();
    assert!(matches!(
        &told[told.len() - 2..],
        [DriverEvent::Appended(event), DriverEvent::Ended(DriverEnd::Stopped)]
            if event.event_type == ce::INTERRUPTED && event.causes.contains(&calls[1].id)
    ));
    // Whoever asks again is told why there is nothing to get.
    let stopped = DriverError::Ended(DriverEnd::Stopped);
    assert_eq!(driver.stop().map(|_| ()).unwrap_err(), stopped);
    release.wait();

    // The writer is free again. Turns of an earlier run are found like any other.
    drop(log);
    let again = spawn_with(None, on_disk(&ledger));
    let before = again.reader().snapshot_end();
    say(&again, "back").unwrap();
    let end = again.wait_turn(before, LONG).unwrap();
    drop(again.stop().unwrap());
    let reopened = spawn_with(None, on_disk(&ledger));
    assert_eq!(reopened.wait_turn(0, Duration::ZERO).unwrap().id, end.id);
}

#[test]
fn a_stop_gets_through_a_flood_that_uses_up_the_dispatch_budget() {
    // One run takes in 20 events. The model sends 200, so the run gives up, and
    // far more than another run or two can take is queued ahead of the stop.
    let driver = spawn_with(
        None,
        KernelOptions {
            max_dispatch_per_run: 20,
            ..Default::default()
        },
    );
    let events = driver.subscribe();
    say(&driver, "flood").unwrap();
    loop {
        if let DriverEvent::Appended(event) = events.recv_timeout(LONG).unwrap() {
            if event.payload["code"] == "core.dispatch_budget_exceeded" {
                break;
            }
        }
    }
    let (done, finished) = mpsc::channel();
    std::thread::spawn(move || done.send(driver.stop().is_ok()));
    assert!(finished.recv_timeout(LONG).expect("stop must return"));
}

#[test]
fn a_shared_stream_can_be_told_to_stop_while_others_wait() {
    let driver = Arc::new(spawn());
    let events = driver.subscribe();
    let waiting: Vec<_> = [LONG, Duration::MAX]
        .map(|timeout| {
            let driver = Arc::clone(&driver);
            std::thread::spawn(move || driver.wait_turn(0, timeout))
        })
        .into();
    // In the middle of a turn, which will now never end.
    say(&driver, "hold").unwrap();
    until_holding(&events);
    driver.request_stop();
    let stopped = DriverError::Ended(DriverEnd::Stopped);
    assert_eq!(say(&driver, "too late").unwrap_err(), stopped);
    for waiter in waiting {
        assert_eq!(waiter.join().unwrap().map(|_| ()).unwrap_err(), stopped);
    }
    let last = events.iter().last().unwrap();
    assert!(matches!(last, DriverEvent::Ended(DriverEnd::Stopped)));
    assert_eq!(driver.ended(), Some(DriverEnd::Stopped));
    assert!(driver.stop().is_ok(), "the ledger is still there to take");
}

#[test]
fn an_accepted_event_is_recorded_even_if_a_stop_comes_right_after() {
    for _ in 0..50 {
        let driver = Arc::new(spawn());
        let talking = {
            let driver = Arc::clone(&driver);
            std::thread::spawn(move || (0..).take_while(|_| say(&driver, "x").is_ok()).count())
        };
        std::thread::yield_now();
        let log = driver.stop().unwrap();
        let accepted = talking.join().unwrap();
        let recorded = log.replay(1).unwrap();
        let said = recorded
            .iter()
            .filter(|event| event.event_type == ce::USER_MESSAGE);
        assert_eq!(said.count(), accepted);
    }
}

#[test]
fn dropping_a_driver_ends_its_stream() {
    let driver = spawn();
    let (events, reader) = (driver.subscribe(), driver.reader());
    drop(driver);
    let last = events.iter().last().unwrap();
    assert!(matches!(last, DriverEvent::Ended(DriverEnd::Stopped)));
    assert!(!reader.is_empty(), "the reader outlives the stream");
}

#[test]
fn a_failed_ledger_write_ends_one_stream_and_tells_everyone() {
    let temp = tempfile::tempdir().unwrap();
    let (broken_at, healthy_at) = (
        temp.path().join("broken.ledger"),
        temp.path().join("healthy.ledger"),
    );
    let broken = spawn_with(None, on_disk(&broken_at));
    let healthy = spawn_with(None, on_disk(&healthy_at));
    say(&broken, "one").unwrap();
    let end = broken.wait_turn(0, LONG).unwrap();
    let events = broken.subscribe();
    break_ledger(&broken_at);
    say(&broken, "lost").unwrap();
    let Err(DriverError::Ended(why)) = broken.wait_turn(end.seq, LONG) else {
        panic!("the turn cannot have ended");
    };
    let DriverEnd::LedgerFailed(problem) = &why else {
        panic!("{why:?}");
    };
    assert!(
        problem.starts_with("cannot write the ledger: "),
        "{problem}"
    );
    assert_eq!(broken.ended().as_ref(), Some(&why));
    assert_eq!(say(&broken, "more"), Err(DriverError::Ended(why.clone())));
    assert_eq!(
        broken.interrupt("button", "pressed"),
        Err(DriverError::Ended(why.clone()))
    );
    // Those who listened, and those who come late.
    for events in [events, broken.subscribe()] {
        let told: Vec<_> = events.iter().collect();
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(matches!(&told[0], DriverEvent::Ended(end) if *end == why));
    }
    // What was recorded can still be read, and the ledger comes back.
    assert_eq!(reply(&broken, &end)["text"], "one");
    assert!(broken.stop().unwrap().write_failure().is_some());

    say(&healthy, "two").unwrap();
    let end = healthy.wait_turn(0, LONG).unwrap();
    assert_eq!(reply(&healthy, &end)["text"], "two");
}

#[test]
fn a_failed_ledger_is_reported_without_waiting_for_a_stuck_component() {
    let temp = tempfile::tempdir().unwrap();
    let ledger = temp.path().join("stream.ledger");
    let release = Arc::new(Barrier::new(2));
    // Winding down takes longer than the test is willing to wait.
    let driver = spawn_with(
        Some(Arc::clone(&release)),
        KernelOptions {
            shutdown_timeout: LONG * 6,
            ..on_disk(&ledger)
        },
    );
    let events = driver.subscribe();
    say(&driver, "ignore").unwrap();
    until_holding(&events);
    break_ledger(&ledger);
    say(&driver, "lost").unwrap();
    let told = loop {
        if let DriverEvent::Ended(end) = events.recv_timeout(LONG).unwrap() {
            break end;
        }
    };
    assert!(matches!(told, DriverEnd::LedgerFailed(_)), "{told:?}");
    release.wait();
    assert!(driver.stop().unwrap().write_failure().is_some());
}

#[test]
#[should_panic(expected = "a kernel can have only one driver")]
fn a_kernel_that_is_already_driven_is_refused() {
    let mut kernel = Kernel::start(
        &AssemblyManifest {
            instances: [].into(),
            wires: vec![],
        },
        &HashMap::new(),
        &mut HashMap::new(),
        KernelOptions::default(),
    )
    .unwrap();
    let _wakes = kernel.take_wake_receiver();
    StreamDriver::spawn(kernel);
}
