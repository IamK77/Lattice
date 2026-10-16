//! Real event prefixes represent crashes between independently committed facts.
use super::*;

fn completed_work() -> Vec<EventEnvelope> {
    let dir = tempfile::tempdir().unwrap();
    let mut kernel = start(
        dir.path(),
        None,
        vec![
            write("draft", "wrong"),
            text("wrong candidate"),
            review(
                "revise",
                "observed",
                vec!["$last"],
                "replace wrong with corrected",
            ),
            write("repair", "corrected"),
            text("corrected candidate"),
            review("accept", "observed", vec!["$last"], ""),
        ],
        json!({}),
    );
    input(&mut kernel, "write corrected to answer.txt");
    let events = settle(&mut kernel);
    assert_eq!(replies(&events).len(), 1);
    kernel.shutdown();
    events
}

pub(super) fn prefix(path: &Path, events: &[EventEnvelope]) {
    let mut text = String::new();
    for event in events {
        text.push_str(&serde_json::to_string(event).unwrap());
        text.push('\n');
    }
    std::fs::write(path, text).unwrap();
}

fn last_state(events: &[EventEnvelope]) -> &Value {
    &events
        .iter()
        .rev()
        .find(|e| e.source == "loop" && e.event_type == rl::DECISION)
        .unwrap()
        .payload["state"]
}

#[test]
fn crash_prefixes_recover_tail_facts_feedback_and_only_actually_published_replies() {
    let events = completed_work();
    let position = |pick: &dyn Fn(&EventEnvelope) -> bool| events.iter().position(pick).unwrap();
    let cuts = [
        position(&|e| e.source == "model" && e.payload["toolCalls"][0]["id"] == "draft"),
        position(&|e| e.event_type == ce::TOOL_EXEC_COMPLETED && e.payload["call"] == "draft"),
        position(&|e| {
            e.source == "model"
                && e.payload["text"]
                    .as_str()
                    .is_some_and(|t| t.contains("replace wrong with corrected"))
        }),
        position(&|e| e.event_type == rl::DECISION && e.payload["action"] == "accepted"),
        position(&|e| e.event_type == ce::OUTPUT_REPLY),
    ];
    for (case, cut) in cuts.into_iter().enumerate() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = dir.path().join("prefix.jsonl");
        prefix(&ledger, &events[..=cut]);
        let artifact = dir.path().join("answer.txt");
        std::fs::write(&artifact, "changed while stopped").unwrap();
        let mut kernel = start(dir.path(), Some(&ledger), vec![Value::Null], json!({}));
        let restored = settle(&mut kernel);
        assert_eq!(
            asks(&restored).len(),
            asks(&events[..=cut]).len(),
            "restore must not ask a model"
        );
        assert_eq!(
            replies(&restored).len(),
            usize::from(case == 4),
            "a decided reply is not a published reply"
        );
        assert_eq!(
            std::fs::read_to_string(&artifact).unwrap(),
            "changed while stopped",
            "restore must not replay a write"
        );
        input(&mut kernel, "Continue from the actual current state");
        let continued = settle(&mut kernel);
        let state = last_state(&continued);
        let calls = if case == 4 {
            0
        } else if case >= 3 {
            2
        } else {
            1
        };
        assert_eq!(
            state["tool_calls"], calls,
            "case {case}: facts after the last decision must survive"
        );
        if (1..=3).contains(&case) {
            assert!(
                state["evidence"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v["event"] == events[cuts[1]].id),
                "case {case}: {state}"
            );
        }
        if (2..=3).contains(&case) {
            assert!(
                state["reflections"]
                    .to_string()
                    .contains("replace wrong with corrected"),
                "case {case}: feedback is a recorded observation even before the next decision"
            );
        }
        let request = *asks(&continued).last().unwrap();
        let parts = request.payload["input"]["parts"].as_array().unwrap();
        let public: Vec<_> = parts
            .iter()
            .filter_map(|part| part["event"].as_str())
            .filter(|id| {
                kernel.log().reader().get(id).unwrap().unwrap().event_type == ce::OUTPUT_REPLY
            })
            .collect();
        if case == 4 {
            assert_eq!(public, vec![events[cut].id.as_str()]);
            for messages in published::dialects(&kernel, parts) {
                assert!(
                    published::content(&messages).contains(&events[cut].payload.to_string()),
                    "actual delivery must survive as model-visible context"
                );
            }
        } else {
            assert!(
                public.is_empty(),
                "private candidates must not be described as published"
            );
        }
        kernel.shutdown();
    }
}

#[test]
fn an_unreadable_workflow_state_blocks_later_execution_instead_of_starting_fresh() {
    let mut events = completed_work();
    let decision = events
        .iter_mut()
        .rev()
        .find(|e| e.event_type == rl::DECISION)
        .unwrap();
    decision.payload["state"]["v"] = json!(999);
    let dir = tempfile::tempdir().unwrap();
    let ledger = dir.path().join("unsupported.jsonl");
    prefix(&ledger, &events);
    let mut kernel = start(dir.path(), Some(&ledger), vec![Value::Null], json!({}));
    kernel.run_until_quiescent().unwrap();
    input(&mut kernel, "Continue");
    kernel.run_until_quiescent().unwrap();
    let after = kernel.log().replay(1).unwrap();
    assert_eq!(
        asks(&after).len(),
        asks(&events).len(),
        "bad recovery state must not allow a fresh model call"
    );
    // The shared host retires a failed instance; it cannot publish a reply.
    assert_eq!(replies(&after).len(), replies(&events).len());
    let failure = after
        .iter()
        .find(|e| e.event_type == ce::ERROR && e.payload["code"] == "core.component_failed")
        .unwrap();
    assert_eq!(failure.payload["detail"]["phase"], "restore");
    assert_eq!(
        failure.payload["detail"]["operation"],
        "restore Reflexion workflow"
    );
    kernel.shutdown();
}

#[test]
fn next_turn_sees_the_exact_published_stop_message_not_the_private_verdict() {
    let dir = tempfile::tempdir().unwrap();
    let mut kernel = start(
        dir.path(),
        None,
        vec![
            text("private candidate"),
            review("stop", "unverified", vec![], ""),
            Value::Null,
        ],
        json!({}),
    );
    input(&mut kernel, "An unresolved task");
    let before = settle(&mut kernel);
    let reply = replies(&before)[0];
    let visible = reply.payload["text"].as_str().unwrap();
    assert!(visible.starts_with("Completion was not verified."));
    input(&mut kernel, "Explain your last message");
    let after = settle(&mut kernel);
    let request = *asks(&after).last().unwrap();
    let parts = request.payload["input"]["parts"].as_array().unwrap();
    assert_eq!(parts.iter().filter(|p| p["event"] == reply.id).count(), 1);
    for messages in published::dialects(&kernel, parts) {
        let text = published::content(&messages);
        assert!(
            text.contains(&serde_json::to_string(visible).unwrap()),
            "the exact public text belongs in context: {text}"
        );
    }
    kernel.shutdown();
}

#[test]
fn v1_state_upgrades_without_trusting_its_candidate_as_a_delivered_reply() {
    let mut events = completed_work();
    let reply_id = replies(&events)[0].id.clone();
    let decision = events
        .iter_mut()
        .rev()
        .find(|e| e.event_type == rl::DECISION)
        .unwrap();
    decision.payload["state"]["v"] = json!(1);
    decision.payload["state"]
        .as_object_mut()
        .unwrap()
        .remove("started");
    decision.payload["state"]["last_reply"] = json!("not-a-public-reply");
    let dir = tempfile::tempdir().unwrap();
    let ledger = dir.path().join("v1.jsonl");
    prefix(&ledger, &events);
    let mut kernel = start(dir.path(), Some(&ledger), vec![Value::Null], json!({}));
    settle(&mut kernel);
    input(&mut kernel, "Continue");
    let after = settle(&mut kernel);
    assert_eq!(last_state(&after)["v"], 2);
    let request = *asks(&after).last().unwrap();
    let parts = request.payload["input"]["parts"].as_array().unwrap();
    assert_eq!(parts.iter().filter(|p| p["event"] == reply_id).count(), 1);
    for messages in published::dialects(&kernel, parts) {
        let text = published::content(&messages);
        assert!(text.contains(&replies(&events)[0].payload.to_string()));
        assert!(!text.contains("not-a-public-reply"));
    }
    kernel.shutdown();
}

#[test]
fn recovery_excludes_duplicate_and_foreign_model_work_from_evidence() {
    let all = completed_work();
    let through = all
        .iter()
        .position(|e| e.event_type == ce::TOOL_EXEC_COMPLETED && e.payload["call"] == "draft")
        .unwrap();
    let mut events = all[..=through].to_vec();
    let mut duplicate = events
        .iter()
        .find(|e| e.source == "model" && e.event_type == ce::MODEL_CALL_COMPLETED)
        .unwrap()
        .clone();
    duplicate.id = "duplicate-model-outcome".into();
    duplicate.seq = events.last().unwrap().seq + 1;
    events.push(duplicate);
    let mut foreign = asks(&events)[0].clone();
    foreign.id = "foreign-model-request".into();
    foreign.seq = events.last().unwrap().seq + 1;
    foreign.source = "other-loop".into();
    events.push(foreign);
    let mut outcome = events
        .iter()
        .find(|e| e.id == "duplicate-model-outcome")
        .unwrap()
        .clone();
    outcome.id = "foreign-model-outcome".into();
    outcome.seq = events.last().unwrap().seq + 1;
    outcome.causes = vec!["foreign-model-request".into()];
    outcome.payload = write("foreign-action", "must not execute");
    events.push(outcome);
    let dir = tempfile::tempdir().unwrap();
    let ledger = dir.path().join("foreign.jsonl");
    prefix(&ledger, &events);
    let mut kernel = start(dir.path(), Some(&ledger), vec![Value::Null], json!({}));
    settle(&mut kernel);
    input(&mut kernel, "Continue");
    let after = settle(&mut kernel);
    assert_eq!(last_state(&after)["tool_calls"], 1);
    assert!(!dir.path().join("answer.txt").exists());
    kernel.shutdown();
}
