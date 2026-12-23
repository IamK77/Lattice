use super::*;
use lattice::EventLog;

#[test]
fn an_answer_is_complete_only_if_the_provider_says_so() {
    for finished in ["stop", "end_turn", "stop_sequence"] {
        assert_eq!(unfinished(Some(finished), Some("text")), None);
        assert!(unfinished(Some(finished), Some(" \n")).is_some());
        assert!(unfinished(Some(finished), None).is_some());
    }
    for cut in [
        "length",
        "max_tokens",
        "content_filter",
        "refusal",
        "pause_turn",
        "",
    ] {
        assert!(unfinished(Some(cut), Some("text")).is_some(), "{cut}");
    }
    let silent = unfinished(None, Some("text")).unwrap();
    assert!(silent.contains("did not say"), "{silent}");
}

#[test]
fn a_stream_that_is_over_has_its_outcome() {
    let ledger = DriverEnd::LedgerFailed("disk full".into());
    let (outcome, text, problem) = over(DriverError::Ended(ledger));
    assert_eq!((outcome, text), (Outcome::LedgerFailed, None));
    assert_eq!(outcome.exit_code(), 1);
    assert!(problem.unwrap().contains("disk full"));
    for error in [
        DriverError::Ended(DriverEnd::Crashed),
        DriverError::LoopFailed("why".into()),
        DriverError::Unreadable("why".into()),
    ] {
        let (outcome, _, problem) = over(error);
        assert_eq!((outcome, problem.is_some()), (Outcome::Broken, true));
        assert_eq!(outcome.exit_code(), 1);
    }
}

#[test]
fn only_failures_since_the_last_opening_count() {
    let mut log = EventLog::open(ce::core_event_decls(), "s", None).unwrap();
    let mut record = |kind: &str, payload: serde_json::Value| {
        log.append(EventDraft::new(kind, &[], payload), "core")
            .unwrap();
        log.reader()
    };
    let failed = |component: &str| {
        json!({"code": "core.component_failed", "message": "why",
            "detail": {"component": component}})
    };
    record(
        ce::STREAM_OPENED,
        json!({"lattice": "2026-01-01T00:00:00Z", "started": "2026-01-01T00:00:00Z", "instances": {}}),
    );
    let reader = record(ce::ERROR, failed("skills"));
    assert_eq!(since_opened(&reader).unwrap().len(), 1);
    let reader = record(
        ce::STREAM_RESUMED,
        json!({"lattice": "2026-01-01T00:00:00Z", "resumed": "2026-01-01T00:00:00Z", "fromSeq": 1}),
    );
    assert!(since_opened(&reader).unwrap().is_empty());
    let reader = record(ce::ERROR, failed("trust"));
    let early = since_opened(&reader).unwrap();
    assert_eq!(early.len(), 1);
    assert!(Watch::default()
        .observe(&early[0])
        .unwrap()
        .contains("trust"));
}

#[test]
fn a_turn_is_ours_if_it_came_about_through_the_task() {
    let mut log = EventLog::open(ce::core_event_decls(), "s", None).unwrap();
    let mut say = |causes: &[&str]| {
        let draft = EventDraft::new(ce::USER_MESSAGE, causes, json!({"text": "x"}));
        log.append(draft, "ui").unwrap()
    };
    let older = say(&[]);
    let older_turn = say(&[&older.id]);
    let task = say(&[]);
    let other = say(&[&older_turn.id]);
    let step = say(&[&task.id]);
    let both = say(&[&other.id, &step.id]);
    let reader = log.reader();
    let follows = |event| watch::follows(&reader, event, &task.id).unwrap();
    assert!(follows(&step) && follows(&both));
    assert!(!follows(&older_turn) && !follows(&other) && !follows(&task));
}

/// The model is told to stop at its deadline, and says how far it got. Or it
/// says nothing, and the kernel ends the call.
#[test]
fn a_model_that_takes_too_long_is_named_as_the_reason() {
    for (component, answers, expected) in [
        ("model", true, "the model did not answer within 600s"),
        ("model", false, "the model did not answer within 600s"),
        (
            "ctx",
            false,
            "the component `ctx` did not finish within 600s",
        ),
    ] {
        let mut log = EventLog::open(ce::core_event_decls(), "s", None).unwrap();
        let mut record = |kind: &str, causes: &[&str], payload: serde_json::Value, source: &str| {
            let draft = EventDraft::new(kind, causes, payload).with_reason("late");
            log.append(draft, source).unwrap()
        };
        let request = json!({"model": "m", "input": {"parts": [], "fingerprint": "f"}});
        let earlier = record(ce::MODEL_CALL_STARTED, &[], request.clone(), "ctx");
        let call = record(ce::MODEL_CALL_STARTED, &[], request, "ctx");
        let late =
            |component: &str, limit: u64| json!({"component": component, "timeoutMs": limit});
        let on_time = record(
            ce::MODEL_CALL_COMPLETED,
            &[&earlier.id],
            json!({"status": "cancelled"}),
            "model",
        );
        // Somebody else was slow with the same event
        record(
            ce::DEADLINE_EXCEEDED,
            &[&call.id],
            late("watcher", 5),
            "core",
        );
        record(
            ce::DEADLINE_EXCEEDED,
            &[&call.id],
            late(component, 600_000),
            "core",
        );
        if answers {
            record(
                ce::DEADLINE_EXCEEDED,
                &[&call.id],
                late("watcher", 5),
                "core",
            );
        }
        let ending = match answers {
            true => record(
                ce::MODEL_CALL_COMPLETED,
                &[&call.id],
                json!({"status": "cancelled", "text": "half"}),
                "model",
            ),
            false => record(
                ce::INTERRUPTED,
                &[&call.id],
                json!({"by": "deadline"}),
                "core",
            ),
        };
        let reader = log.reader();
        assert_eq!(out_of_time(&reader, &ending).as_deref(), Some(expected));
        assert_eq!(out_of_time(&reader, &on_time), None);
    }
}

struct Slow;
impl lattice::Component for Slow {
    fn handle(&mut self, port: &str, event: &EventEnvelope, ctx: &mut lattice::Ctx) {
        if port == "request" {
            while !ctx.cancelled() {
                std::thread::sleep(Duration::from_millis(1));
            }
            let half = json!({"status": "cancelled", "text": "half an ans"});
            let half = EventDraft::new(ce::MODEL_CALL_COMPLETED, &[&event.id], half);
            ctx.emit("result", half);
        }
    }
}

#[test]
fn what_a_late_model_had_written_is_kept_but_is_no_answer() {
    use lattice::components::{minimal_loop, scripted_model, silent_ui};
    use lattice::{AssemblyManifest, ComponentInstance, Factory, Wire};
    let mut model = scripted_model::manifest();
    model.handle_timeout_ms = Some(1);
    let registry = [silent_ui::manifest(), minimal_loop::manifest(), model]
        .map(|part| (part.name.clone(), part));
    let parts = [
        ("ui", silent_ui::NAME),
        ("loop", minimal_loop::NAME),
        ("model", scripted_model::NAME),
    ];
    let assembly = AssemblyManifest {
        instances: parts
            .map(|(id, component)| (id.to_string(), ComponentInstance::new(component, None)))
            .into(),
        wires: vec![
            Wire::new("ui.user", "loop.input"),
            Wire::new("loop.ask", "model.request"),
            Wire::new("model.result", "loop.model"),
        ],
    };
    let factories: [(String, Factory); 3] = [
        (
            silent_ui::NAME.into(),
            Box::new(|_| Box::new(silent_ui::SilentUi::new(Default::default()))),
        ),
        (
            minimal_loop::NAME.into(),
            Box::new(|c| Box::new(minimal_loop::MinimalLoop::from_config(c))),
        ),
        (scripted_model::NAME.into(), Box::new(|_| Box::new(Slow))),
    ];
    let options = KernelOptions::default();
    let kernel = Kernel::start(&assembly, &registry.into(), &mut factories.into(), options);
    let driver = StreamDriver::spawn(kernel.unwrap());
    let task = EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": "x"}));
    driver.inject("ui", "user", task).unwrap();
    let turn = driver.wait_turn(0, Duration::from_secs(30)).unwrap();
    let (outcome, text, problem) = ending(&driver, turn);
    assert_eq!(outcome, Outcome::Unanswered);
    assert_eq!(outcome.exit_code(), 1);
    assert_eq!(text.as_deref(), Some("half an ans"));
    assert_eq!(
        problem.as_deref(),
        Some("the model did not answer within 1ms")
    );
}
