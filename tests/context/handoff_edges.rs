use super::*;

fn command(kernel: &mut Kernel, channel: &str) {
    kernel.injector("ui").emit(
        "answer",
        EventDraft::new(ce::EXTERNAL_INPUT, &[], json!({"channel":channel})),
    );
    kernel.run_until_quiescent().unwrap();
}

#[test]
fn manual_retry_cannot_overtake_the_previous_failure_handoff() {
    let mut kernel = fixture_controlled(None, true, false, Delay::Outcomes);
    let (ask, first) = pending(&mut kernel);
    complete(
        &mut kernel,
        &first,
        json!({"status":"error","error":{"code":"failed","message":"synthetic failure","blame":"provider"}}),
    );
    command(&mut kernel, context_gate::COMPACT_CHANNEL);
    let before = kernel.log().replay(1).unwrap();
    assert_eq!(
        before
            .iter()
            .filter(|e| e.payload["purpose"] == context_gate::CONDENSE_PURPOSE)
            .count(),
        1,
        "a new attempt cannot inherit waits whose failure is recorded but not yet delivered"
    );
    command(&mut kernel, "test.release-handoff");
    let settled = kernel.log().replay(1).unwrap();
    assert_eq!(
        settled.iter().filter(|e| ce::ends_call(e, &ask.id)).count(),
        1
    );
    command(&mut kernel, context_gate::COMPACT_CHANNEL);
    let events = kernel.log().replay(1).unwrap();
    let second = events
        .iter()
        .rev()
        .find(|e| e.payload["purpose"] == context_gate::CONDENSE_PURPOSE)
        .unwrap()
        .clone();
    assert_ne!(second.id, first.id);
    complete(
        &mut kernel,
        &second,
        json!({"status":"ok","text":GOOD_SUMMARY}),
    );
    assert_eq!(
        main_requests(&kernel.log().replay(1).unwrap()).len(),
        3,
        "manual recovery does not answer the old ordinary request"
    );
    kernel.shutdown();
}

#[test]
fn late_success_from_a_settled_attempt_cannot_replace_a_newer_outcome() {
    for newer_success in [false, true] {
        let mut kernel = fixture(None);
        let (_, first) = pending(&mut kernel);
        complete(&mut kernel, &first, json!({"status":"cancelled"}));
        command(&mut kernel, context_gate::COMPACT_CHANNEL);
        let events = kernel.log().replay(1).unwrap();
        let second = events
            .iter()
            .rev()
            .find(|e| e.payload["purpose"] == context_gate::CONDENSE_PURPOSE)
            .unwrap()
            .clone();
        assert_ne!(second.id, first.id);
        complete(
            &mut kernel,
            &second,
            if newer_success {
                json!({"status":"ok","text":GOOD_SUMMARY})
            } else {
                json!({"status":"error","error":{"code":"newer.failed","message":"newer failure","blame":"provider"}})
            },
        );
        let before = kernel.log().replay(1).unwrap();
        let summaries: Vec<_> = before
            .iter()
            .filter(|e| e.event_type == context_gate::SUMMARY)
            .map(|e| e.id.clone())
            .collect();
        let reader = kernel.log().reader();
        let status = context_gate::CompactionObserver::default()
            .status_at(&reader, reader.snapshot_end())
            .unwrap();
        complete(
            &mut kernel,
            &first,
            json!({"status":"ok","text":GOOD_SUMMARY}),
        );
        let after = kernel.log().replay(1).unwrap();
        assert_eq!(
            after
                .iter()
                .filter(|e| e.event_type == context_gate::SUMMARY)
                .map(|e| e.id.clone())
                .collect::<Vec<_>>(),
            summaries,
            "a settled older call must not publish a replacement"
        );
        assert_eq!(after.last().unwrap().event_type, context_gate::DECISION);
        assert_eq!(
            after.last().unwrap().payload,
            json!({"scale":"window","action":"compact_skipped","late":true})
        );
        assert_eq!(
            context_gate::CompactionObserver::default()
                .status_at(&reader, reader.snapshot_end())
                .unwrap()
                .unwrap()
                .failure,
            status.unwrap().failure
        );
        assert_eq!(main_requests(&after).len(), 3);
        kernel.shutdown();
    }
}

#[test]
fn interrupted_compactor_settles_only_its_own_call_and_the_gate_ends_the_wait() {
    let mut kernel = fixture_with_compactor(None, true, true);
    let (ask, compact) = pending(&mut kernel);
    let events = kernel.log().replay(1).unwrap();
    let compact_outcome = events
        .iter()
        .find(|e| ce::ends_call(e, &compact.id))
        .unwrap();
    assert_eq!(compact_outcome.event_type, ce::INTERRUPTED);
    assert_eq!(compact_outcome.source, "core");
    let outcomes: Vec<_> = events
        .iter()
        .filter(|e| ce::ends_call(e, &ask.id))
        .collect();
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0].source, "gate");
    assert_eq!(main_requests(&events).len(), 3);
    assert!(!events.iter().any(|e| e.event_type == ce::ERROR));
    kernel.shutdown();
}

fn pending(kernel: &mut Kernel) -> (lattice::EventEnvelope, lattice::EventEnvelope) {
    say(kernel, "read source and two more results");
    let events = kernel.log().replay(1).unwrap();
    assert_eq!(main_requests(&events).len(), 3);
    let ask = events
        .iter()
        .rev()
        .find(|e| e.source == "loop" && e.event_type == ce::MODEL_CALL_STARTED)
        .unwrap()
        .clone();
    let compact = events
        .iter()
        .find(|e| e.payload["purpose"] == context_gate::CONDENSE_PURPOSE)
        .unwrap()
        .clone();
    (ask, compact)
}

fn complete(kernel: &mut Kernel, compact: &lattice::EventEnvelope, payload: Value) {
    kernel.injector("cmodel").emit(
        "result",
        EventDraft::new(ce::MODEL_CALL_COMPLETED, &[&compact.id], payload),
    );
    kernel.run_until_quiescent().unwrap();
}

#[test]
fn failed_cancelled_and_invalid_compaction_settle_the_wait_without_forwarding_or_retry() {
    for payload in [
        json!({"status":"error","error":{"code":"unavailable","message":"synthetic failure","blame":"provider","retryable":true}}),
        json!({"status":"cancelled"}),
        json!({"status":"ok","text":"incomplete"}),
        json!({"status":"ok","text":GOOD_SUMMARY,"stopReason":"length"}),
    ] {
        let mut kernel = fixture(None);
        let (ask, compact) = pending(&mut kernel);
        say(&mut kernel, "queued while compaction is pending");
        complete(&mut kernel, &compact, payload);
        let events = kernel.log().replay(1).unwrap();
        assert_eq!(main_requests(&events).len(), 3);
        assert_eq!(
            events.iter().filter(|e| ce::ends_call(e, &ask.id)).count(),
            1
        );
        let interrupted = events.iter().find(|e| ce::ends_call(e, &ask.id)).unwrap();
        assert_eq!(interrupted.event_type, ce::INTERRUPTED);
        assert!(interrupted
            .reason
            .as_deref()
            .unwrap()
            .contains("Original context was retained"));
        assert_eq!(
            events
                .iter()
                .filter(|e| e.payload["purpose"] == context_gate::CONDENSE_PURPOSE)
                .count(),
            1
        );
        assert!(!events.iter().any(|e| e.event_type == context_gate::SUMMARY));
        assert!(!events.iter().any(|e| e.event_type == ce::ERROR));
        kernel.shutdown();
    }
}

#[test]
fn user_stop_settles_the_wait_and_late_compaction_cannot_resume_it() {
    let mut kernel = fixture(None);
    let (ask, compact) = pending(&mut kernel);
    kernel.injector("ui").emit(
        "interrupt",
        EventDraft::new(ce::INTERRUPTED, &[], json!({"by":"user"})).with_reason("stop"),
    );
    kernel.run_until_quiescent().unwrap();
    let stopped = kernel.log().replay(1).unwrap();
    assert_eq!(
        stopped.iter().filter(|e| ce::ends_call(e, &ask.id)).count(),
        1
    );
    complete(
        &mut kernel,
        &compact,
        json!({"status":"ok","text":GOOD_SUMMARY}),
    );
    let after = kernel.log().replay(1).unwrap();
    assert_eq!(main_requests(&after).len(), 3);
    assert_eq!(
        after.iter().filter(|e| ce::ends_call(e, &ask.id)).count(),
        1
    );
    assert!(!after.iter().any(|e| e.event_type == ce::ERROR));
    kernel.shutdown();
}

#[test]
fn restart_after_compaction_completion_still_settles_the_unforwarded_main_request() {
    for finish in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("handoff.ledger");
        let mut kernel = fixture_with_delivery(Some(&path), false);
        let (ask, compact) = pending(&mut kernel);
        if finish {
            complete(
                &mut kernel,
                &compact,
                json!({"status":"ok","text":GOOD_SUMMARY}),
            );
        }
        let before = kernel.log().replay(1).unwrap();
        assert_eq!(main_requests(&before).len(), 3);
        assert!(
            ce::hanging_chain_heads(&before, ce::MODEL_CALL_STARTED).contains(&ask.id),
            "compactor completion must not settle the ordinary request"
        );
        let tool_results = before
            .iter()
            .filter(|e| e.event_type == ce::TOOL_EXEC_COMPLETED)
            .count();
        kernel.shutdown();
        let mut reopened = fixture(Some(&path));
        reopened.run_until_quiescent().unwrap();
        let after = reopened.log().replay(1).unwrap();
        assert_eq!(
            main_requests(&after).len(),
            3,
            "recovery never resubmits a held model call"
        );
        assert_eq!(
            after.iter().filter(|e| ce::ends_call(e, &ask.id)).count(),
            1
        );
        assert_eq!(
            after
                .iter()
                .filter(|e| e.event_type == ce::TOOL_EXEC_COMPLETED)
                .count(),
            tool_results
        );
        assert!(!after.iter().any(|e| e.event_type == ce::ERROR));
        reopened.shutdown();
    }
}

/// How the gate ended a request it had held back.
fn held_back(kernel: &Kernel, ask: &str) -> Value {
    let events = kernel.log().replay(1).unwrap();
    let ended: Vec<_> = events.iter().filter(|e| ce::ends_call(e, ask)).collect();
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].event_type, ce::INTERRUPTED);
    assert_eq!(ended[0].payload["by"], "context");
    ended[0].payload["cause"].clone()
}

fn last_ask(kernel: &Kernel) -> String {
    let events = kernel.log().replay(1).unwrap();
    let ask = events
        .iter()
        .rfind(|e| e.source == "loop" && e.event_type == ce::MODEL_CALL_STARTED);
    ask.unwrap().id.clone()
}

#[test]
fn a_held_request_says_what_kept_the_context_from_being_compacted() {
    for (outcome, cause) in [
        (
            json!({"status":"error","error":{"code":"unavailable","message":"synthetic failure","blame":"provider"}}),
            "failed",
        ),
        (json!({"status":"ok","text":"incomplete"}), "failed"),
        (json!({"status":"cancelled"}), "ended"),
    ] {
        let mut kernel = fixture(None);
        let (ask, compact) = pending(&mut kernel);
        complete(&mut kernel, &compact, outcome);
        assert_eq!(held_back(&kernel, &ask.id), cause);
        if cause == "failed" {
            // Still over the limit, and paused: the next one is not sent either.
            say(&mut kernel, "again");
            let next = last_ask(&kernel);
            assert_ne!(next, ask.id);
            assert_eq!(held_back(&kernel, &next), "failed");
        }
        kernel.shutdown();
    }

    let mut lost = fixture_with_compactor(None, true, true);
    let (ask, _) = pending(&mut lost);
    assert_eq!(held_back(&lost, &ask.id), "ended");
    lost.shutdown();

    let mut short = condensing_kernel_with(
        json!({"script":[]}),
        json!({"script":[{"status":"ok","text":"one","usage":{"input_tokens":900}}]}),
        json!({"profile":{"contextWindow":1000},"ratio":0.5,"condense":true}),
        true,
        None,
    );
    say(&mut short, "one long message");
    say(&mut short, "another");
    assert_eq!(held_back(&short, &last_ask(&short)), "too_few");
    short.shutdown();
}

#[test]
fn a_person_who_ends_the_wait_is_not_told_that_compaction_did() {
    let stop: fn(&mut Kernel) = |kernel| {
        kernel.injector("ui").emit(
            "interrupt",
            EventDraft::new(ce::INTERRUPTED, &[], json!({"by":"user"})),
        );
        kernel.run_until_quiescent().unwrap();
    };
    let change: fn(&mut Kernel) = |kernel| command(kernel, context_gate::MODEL_CHANNEL);
    for end in [stop, change] {
        let mut kernel = fixture(None);
        let (ask, _) = pending(&mut kernel);
        end(&mut kernel);
        assert_eq!(held_back(&kernel, &ask.id), Value::Null);
        kernel.shutdown();
    }
}

#[test]
fn a_stop_recorded_before_the_compaction_is_sent_ends_the_wait_without_a_cause() {
    // The gate hears of its own decision before it hears of the stop, but the
    // stop is on the ledger by then.
    let mut kernel = fixture_controlled(None, true, false, Delay::LaunchUntilStop);
    let ui = kernel.injector("ui");
    let mut stopped = false;
    kernel.subscribe_log(move |event| {
        if event.payload["action"] == "condense" && !std::mem::replace(&mut stopped, true) {
            ui.emit(
                "interrupt",
                EventDraft::new(ce::INTERRUPTED, &[], json!({"by":"user"})),
            );
        }
    });
    say(&mut kernel, "read source and two more results");
    let events = kernel.log().replay(1).unwrap();
    assert!(!events
        .iter()
        .any(|e| e.payload["purpose"] == context_gate::CONDENSE_PURPOSE));
    assert!(events.iter().any(|e| {
        e.payload["action"] == "compact_skipped"
            && e.reason.as_deref() == Some("Compaction cancelled")
    }));
    assert_eq!(held_back(&kernel, &last_ask(&kernel)), Value::Null);
    kernel.shutdown();
}

#[test]
fn a_compaction_that_runs_out_of_time_is_not_called_cancelled() {
    let mut kernel = fixture_controlled(None, true, false, Delay::Compaction);
    say(&mut kernel, "read source and two more results");
    let events = kernel.log().replay(1).unwrap();
    let skipped: Vec<_> = events
        .iter()
        .filter(|e| e.payload["action"] == "compact_skipped")
        .collect();
    assert_eq!(skipped.len(), 1);
    assert_eq!(
        skipped[0].reason.as_deref(),
        Some("Compaction ran out of time")
    );
    assert_eq!(held_back(&kernel, &last_ask(&kernel)), "ended");
    kernel.shutdown();
}

#[test]
fn a_message_sent_before_a_stopped_compaction_has_ended_does_not_blame_it() {
    let mut kernel = fixture(None);
    let (_, compact) = pending(&mut kernel);
    kernel.injector("ui").emit(
        "interrupt",
        EventDraft::new(ce::INTERRUPTED, &[], json!({"by":"user"})),
    );
    kernel.run_until_quiescent().unwrap();
    // The compactor has not answered yet, so this has to wait for it.
    say(&mut kernel, "something else");
    let ask = last_ask(&kernel);
    let events = kernel.log().replay(1).unwrap();
    assert!(!events.iter().any(|e| ce::ends_call(e, &ask)));
    complete(&mut kernel, &compact, json!({"status":"cancelled"}));
    assert_eq!(held_back(&kernel, &ask), Value::Null);
    kernel.shutdown();
}
