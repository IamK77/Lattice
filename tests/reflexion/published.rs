use super::*;
use lattice::components::{anthropic_model, openai_model, responses_model};

pub(super) fn dialects(kernel: &Kernel, parts: &[Value]) -> Vec<Vec<Value>> {
    let reader = kernel.log().reader();
    vec![
        anthropic_model::materialize(parts, &reader, None).unwrap(),
        openai_model::materialize(parts, &reader, None).unwrap(),
        responses_model::materialize(parts, &reader, None, "scripted", "http://local").unwrap(),
    ]
}

pub(super) fn content(messages: &[Value]) -> String {
    let mut text = String::new();
    for message in messages {
        if let Some(value) = message["content"].as_str() {
            text.push_str(value);
        }
        for block in message["content"].as_array().into_iter().flatten() {
            if let Some(value) = block["text"].as_str() {
                text.push_str(value);
            }
        }
    }
    text
}

#[test]
fn older_published_stops_survive_later_replies_in_actual_model_material_and_recovery() {
    for reopen in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let ledger = dir.path().join("published.ledger");
        let mut kernel = start(
            dir.path(),
            Some(&ledger),
            vec![
                text("private first candidate"),
                text("invalid-verdict-sentinel"),
                text("Second public answer"),
                review("accept", "reasoned", vec![], ""),
                Value::Null,
            ],
            json!({}),
        );
        input(&mut kernel, "First question");
        settle(&mut kernel);
        input(&mut kernel, "Second question");
        let before = settle(&mut kernel);
        let public: Vec<_> = replies(&before).into_iter().cloned().collect();
        assert_eq!(public.len(), 2);
        assert!(public[0].payload["text"]
            .as_str()
            .unwrap()
            .contains("The verifier returned an invalid decision"));
        if reopen {
            kernel.shutdown();
            kernel = start(dir.path(), Some(&ledger), vec![Value::Null], json!({}));
            settle(&mut kernel);
        }
        input(
            &mut kernel,
            "What did you actually tell me on both earlier turns?",
        );
        let events = settle(&mut kernel);
        let request = latest_request(&events);
        let parts = request.payload["input"]["parts"].as_array().unwrap();
        for reply in &public {
            assert_eq!(
                parts.iter().filter(|p| p["event"] == reply.id).count(),
                1,
                "published history must use ordinary, deduplicated event pointers"
            );
        }
        for messages in dialects(&kernel, parts) {
            let text = content(&messages);
            for reply in &public {
                assert!(
                    text.contains(&reply.payload.to_string()),
                    "the actual published payload must reach every dialect: {text}"
                );
            }
        }
        kernel.shutdown();
    }
}

#[test]
fn a_same_handle_followup_uses_one_pending_reply_then_only_the_recorded_pointer() {
    let dir = tempfile::tempdir().unwrap();
    let mut kernel = start(
        dir.path(),
        None,
        vec![
            Value::Null,
            text("Next public answer"),
            Value::Null,
            Value::Null,
        ],
        json!({}),
    );
    input(&mut kernel, "First question");
    let before = settle(&mut kernel);
    let first = latest_request(&before).clone();
    input(&mut kernel, "A new question while the first call is open");
    settle(&mut kernel);
    answer(
        &mut kernel,
        &first,
        json!({"status":"error","presentation":"deferred","error":{"code":"fixture.failed","message":"Failure reported before the next call","blame":"provider","retryable":false,"transient":false}}),
    );
    let advanced = settle(&mut kernel);
    let reply = replies(&advanced)[0];
    let requests = asks(&advanced);
    assert_eq!(requests.len(), 3);
    let immediate = requests[1].payload["input"]["parts"].as_array().unwrap();
    assert!(
        !immediate.iter().any(|p| p["event"] == reply.id),
        "the id is not guessed before commit"
    );
    for messages in dialects(&kernel, immediate) {
        assert_eq!(
            content(&messages)
                .matches(&reply.payload.to_string())
                .count(),
            1
        );
    }
    let recorded = requests[2].payload["input"]["parts"].as_array().unwrap();
    assert_eq!(
        recorded.iter().filter(|p| p["event"] == reply.id).count(),
        1
    );
    assert!(!recorded.iter().any(|p| p["inline"]["role"] == "assistant"));
    for messages in dialects(&kernel, recorded) {
        assert_eq!(
            content(&messages)
                .matches(&reply.payload.to_string())
                .count(),
            1
        );
    }
    let verifier = latest_request(&advanced).clone();
    let verdict = review("accept", "reasoned", vec![], "")["review"].to_string();
    answer(&mut kernel, &verifier, text(&verdict));
    settle(&mut kernel);
    input(&mut kernel, "Recall both public replies");
    let later = settle(&mut kernel);
    let parts = latest_request(&later).payload["input"]["parts"]
        .as_array()
        .unwrap();
    for public in replies(&later) {
        assert_eq!(parts.iter().filter(|p| p["event"] == public.id).count(), 1);
        for messages in dialects(&kernel, parts) {
            assert_eq!(
                content(&messages)
                    .matches(&public.payload.to_string())
                    .count(),
                1
            );
        }
    }
    kernel.shutdown();
}

#[test]
fn summaries_replace_public_history_without_resurrecting_it_from_inline_memory() {
    use lattice::components::context_gate;
    let dir = tempfile::tempdir().unwrap();
    let mut kernel = start_with(
        dir.path(),
        None,
        vec![
            text("first private candidate"),
            text("invalid-verdict-sentinel"),
            text("Second public answer"),
            review("accept", "reasoned", vec![], ""),
            text("Third public answer"),
            review("accept", "reasoned", vec![], ""),
            text("Fourth public answer"),
            review("accept", "reasoned", vec![], ""),
        ],
        json!({}),
        json!({
            "ctx":{"profile":{"contextWindow":128000,"usageFields":{"input":"prompt_tokens"}},"ratio":1.0,"keepRecentParts":1,"minCondense":1,"condense":true,"nativeCompaction":false},
            "cmodel":{"script":[{"status":"ok","purpose":context_gate::CONDENSE_PURPOSE,"text":"Done: prior discussion summarized\nState: no external work\nOpen: next question\nFacts: public history was summarized"}]}
        }),
    );
    for label in ["First question", "Second question", "Third question"] {
        input(&mut kernel, label);
        settle(&mut kernel);
    }
    let before = settle(&mut kernel);
    let public: Vec<_> = replies(&before).into_iter().cloned().collect();
    assert_eq!(public.len(), 3);
    kernel.injector("ui").emit(
        "answer",
        EventDraft::new(
            ce::EXTERNAL_INPUT,
            &[],
            json!({"channel":context_gate::COMPACT_CHANNEL}),
        ),
    );
    let compacted = settle(&mut kernel);
    let summary = compacted
        .iter()
        .find(|e| e.event_type == context_gate::SUMMARY)
        .unwrap();
    for reply in &public[..2] {
        assert!(
            summary.payload["covers"]
                .as_array()
                .unwrap()
                .contains(&json!(reply.id)),
            "public replies must be eligible for ordinary compaction"
        );
    }
    input(&mut kernel, "Continue after compaction");
    let events = settle(&mut kernel);
    let request = events
        .iter()
        .rev()
        .find(|e| {
            e.source == "ctx"
                && e.event_type == ce::MODEL_CALL_STARTED
                && e.payload["presentation"] == "deferred"
                && e.payload.get("purpose").is_none()
        })
        .unwrap();
    let parts = request.payload["input"]["parts"].as_array().unwrap();
    assert!(parts.iter().any(|p| p["digest"]["of"] == summary.id));
    for reply in &public[..2] {
        assert!(!parts.iter().any(|p| p["event"] == reply.id));
    }
    for messages in dialects(&kernel, parts) {
        let text = content(&messages);
        assert!(text.contains("public history was summarized"));
        for reply in &public[..2] {
            assert!(
                !text.contains(&reply.payload.to_string()),
                "a summary must not be bypassed by a permanent inline copy"
            );
        }
        assert_eq!(
            text.matches(&public[2].payload.to_string()).count(),
            1,
            "the latest reply must not be duplicated by a policy prompt"
        );
    }
    kernel.shutdown();
}

#[test]
fn public_stop_budget_and_cancel_payloads_are_nonempty_material_in_every_dialect() {
    for (outcomes, limits) in [
        (
            vec![text("private candidate"), text("invalid-verdict-sentinel")],
            json!({}),
        ),
        (
            vec![
                write("budget-write", "changed"),
                text("unverified private candidate"),
            ],
            json!({"maxSteps":2}),
        ),
        (vec![json!({"status":"cancelled"})], json!({})),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut kernel = start(dir.path(), None, outcomes, limits);
        input(&mut kernel, "Perform the requested work");
        let events = settle(&mut kernel);
        let public = replies(&events);
        assert_eq!(public.len(), 1);
        let parts = [json!({"event":public[0].id})];
        for messages in dialects(&kernel, &parts) {
            assert!(
                content(&messages).contains(&public[0].payload.to_string()),
                "an explicit public event must render, even when text is null: {messages:?}"
            );
        }
        kernel.shutdown();
    }
}
