use super::*;
use lattice::components::context_gate;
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
    let (outcome, text, problem) = ending(&driver, turn, None);
    assert_eq!(outcome, Outcome::Unanswered);
    assert_eq!(outcome.exit_code(), 1);
    assert_eq!(text.as_deref(), Some("half an ans"));
    assert_eq!(
        problem.as_deref(),
        Some("the model did not answer within 1ms")
    );
}

/// A ledger with the events of the context gate, written by hand.
struct Compacted(EventLog);

impl Compacted {
    fn new() -> Self {
        let mut types = ce::core_event_decls();
        types.extend(context_gate::manifest().events);
        Self(EventLog::open(types, "s", None).unwrap())
    }

    fn record(&mut self, kind: &str, cause: &str, what: serde_json::Value, by: &str) -> String {
        let causes = [cause];
        let causes = if cause.is_empty() { &[][..] } else { &causes };
        let draft = EventDraft::new(kind, causes, what).with_reason("because");
        self.0.append(draft, by).unwrap().id
    }

    /// A call to the model of the conversation, or to the one that compacts.
    fn call(&mut self, cause: &str, compacts: bool) -> String {
        let mut request = json!({"model": "m", "input": {"parts": [], "fingerprint": "f"}});
        if compacts {
            request["purpose"] = json!(context_gate::CONDENSE_PURPOSE);
        }
        self.record(ce::MODEL_CALL_STARTED, cause, request, "ctx")
    }

    fn fails(&mut self, call: &str) -> String {
        let error = json!({"code": "provider.bad_response", "message": "old", "blame": "provider",
            "retryable": false, "transient": false});
        let failed = json!({"status": "error", "error": error});
        self.record(ce::MODEL_CALL_COMPLETED, call, failed, "cmodel")
    }

    /// A turn that the gate ends, and the event with which it does.
    fn turned_away(&mut self, cause: Option<&str>) -> EventEnvelope {
        let ask = self.call("", false);
        let mut end = json!({"by": "context", "component": "ctx"});
        if let Some(cause) = cause {
            end["cause"] = json!(cause);
        }
        let end = self.record(ce::INTERRUPTED, &ask, end, "ctx");
        self.record(ce::TURN_COMPLETED, &end, json!({}), "loop");
        self.0.reader().get(&end).unwrap().unwrap()
    }

    fn blocks(&self) -> bool {
        compaction::blocks(&self.0.reader()).unwrap()
    }
}

/// Trying again costs a request and shortens the conversation, so only where
/// nothing goes on without it.
#[test]
fn a_failed_compaction_is_tried_again_only_if_it_holds_up_the_conversation() {
    let mut log = Compacted::new();
    log.turned_away(Some("too_few"));
    assert!(!log.blocks(), "nothing has failed");
    let call = log.call("", true);
    log.fails(&call);
    let ask = log.call("", false);
    let answer = json!({"status": "ok", "text": "x"});
    let answer = log.record(ce::MODEL_CALL_COMPLETED, &ask, answer, "model");
    log.record(ce::TURN_COMPLETED, &answer, json!({}), "loop");
    assert!(!log.blocks(), "there was room for the last turn");

    // Without a cause: a person stopped it while it waited
    for cause in [Some("failed"), Some("ended"), None] {
        log.turned_away(cause);
        assert!(log.blocks(), "{cause:?}");
    }

    // The gate failed when the conversation was opened, and then it did not
    let gate = json!({"component": "ctx"});
    let failed = json!({"code": "core.component_failed", "message": "x", "detail": gate});
    log.record(ce::ERROR, "", failed, "core");
    assert!(!log.blocks(), "nobody is there to compact");
    let opened = json!({"lattice": "2026-01-01T00:00:00Z", "resumed": "2026-01-01T00:00:00Z",
        "fromSeq": 1});
    log.record(ce::STREAM_RESUMED, "", opened, "core");
    assert!(log.blocks());

    // Somebody chose another model in the terminal
    let chosen = json!({"channel": context_gate::MODEL_CHANNEL, "model": "other"});
    log.record(ce::EXTERNAL_INPUT, "", chosen, "ui");
    assert!(!log.blocks());
}

#[test]
fn a_turn_without_room_is_explained_for_a_script() {
    let mut log = Compacted::new();
    let call = log.call("", true);
    log.fails(&call);
    let said = |event: &EventEnvelope, log: &Compacted, lapsed: Option<&str>| {
        let said = compaction::problem(&log.0.reader(), event, lapsed)?;
        assert!(said.contains("larger context window"), "{said}");
        assert!(!said.contains("/compact"), "{said}");
        Some(said)
    };
    let failed = log.turned_away(Some("failed"));
    let old = said(&failed, &log, None).unwrap();
    assert!(old.ends_with("The reason: old"), "{old}");
    let new = said(&failed, &log, Some("it ran out of time")).unwrap();
    assert!(new.ends_with("The reason: it ran out of time"), "{new}");
    for (cause, words) in [
        ("too_few", "too few older messages"),
        ("ended", "did not come to an end"),
    ] {
        let end = log.turned_away(Some(cause));
        let text = said(&end, &log, None).unwrap();
        assert!(text.contains(words), "{text}");
    }
    let stopped = log.turned_away(None);
    assert_eq!(said(&stopped, &log, None), None);
}

/// The task waits for that, so each way has to be known.
#[test]
fn an_attempt_to_compact_ends_in_every_way_there_is() {
    let decision = |action: &str| json!({"scale": "manual", "action": action});
    let gone = |code: &str| json!({"code": code, "message": "x", "detail": {"component": "ctx"}});
    let crashed = json!({"component": "ctx", "detail": "x"});
    let refused = json!({"code": "core.audit_rejected", "message": "x", "detail": {}});
    let summary = json!({"covers": [], "text": "x"});
    let interrupted = json!({"by": "deadline"});
    let error = || (ce::ERROR, gone("core.component_failed"), "core");
    let skipped = || (context_gate::DECISION, decision("compact_skipped"), "ctx");
    for (with_call, (kind, payload, source), lapsed) in [
        (true, (context_gate::SUMMARY, summary, "ctx"), None),
        (
            true,
            (context_gate::DECISION, decision("suspend"), "ctx"),
            None,
        ),
        // Too few messages, and out of time
        (false, skipped(), Some("because")),
        (true, skipped(), Some("because")),
        // The component that compacts is gone
        (
            true,
            (ce::INTERRUPTED, interrupted, "core"),
            Some("because"),
        ),
        (false, error(), None),
        (true, error(), None),
        (true, (ce::COMPONENT_CRASHED, crashed, "core"), None),
        (true, (ce::ERROR, refused, "core"), None),
    ] {
        let mut log = Compacted::new();
        let mut attempt = compaction::Attempt::default();
        let mut is_over = |log: &Compacted, id: &str| {
            let reader = log.0.reader();
            let event = reader.get(id).unwrap().unwrap();
            attempt.is_over(&reader, &event).unwrap()
        };
        let request = json!({"channel": context_gate::COMPACT_CHANNEL});
        let mut last = log.record(ce::EXTERNAL_INPUT, "", request, "ui");
        assert!(!is_over(&log, &last));
        // Something else that ends meanwhile, or breaks
        for (kind, what) in [
            (
                ce::COMPONENT_CRASHED,
                json!({"component": "cmodel", "detail": "x"}),
            ),
            (
                ce::ERROR,
                json!({"code": "core.component_failed", "message": "x",
                    "detail": {"component": "cmodel"}}),
            ),
        ] {
            let broken = log.record(kind, "", what, "core");
            assert!(!is_over(&log, &broken));
        }
        let other = log.call("", false);
        let other = log.record(ce::INTERRUPTED, &other, json!({"by": "user"}), "core");
        assert!(!is_over(&log, &other));
        if with_call {
            last = log.record(context_gate::DECISION, &last, decision("condense"), "ctx");
            assert!(!is_over(&log, &last));
            last = log.call(&last, true);
            assert!(!is_over(&log, &last));
        }
        let end = log.record(kind, &last, payload, source);
        assert!(is_over(&log, &end), "{kind}");
        assert_eq!(attempt.lapsed.as_deref(), lapsed, "{kind}");
    }

    // Nobody takes the request
    let mut log = Compacted::new();
    let end = log.record(ce::ERROR, "", gone("core.component_failed"), "core");
    let reader = log.0.reader();
    let end = reader.get(&end).unwrap().unwrap();
    let mut attempt = compaction::Attempt::default();
    assert!(attempt.is_over(&reader, &end).unwrap());
}
