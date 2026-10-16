//! Hosted actions are observations, not function requests to execute again.
use super::*;
use lattice::components::responses_wire;

#[test]
fn hosted_results_have_common_status_and_never_become_function_requests() {
    for kind in ["web_search_call", "image_generation_call"] {
        for (status, expected) in [
            (json!("completed"), "ok"),
            (json!("failed"), "error"),
            (Value::Null, "unknown"),
        ] {
            let result = responses_wire::completed(&json!({"status":"completed", "output":[{
                "type":kind,"status":status,"image":{"file":"fixture.png"},"savedPath":"/tmp/fixture.png"
            }]})).unwrap();
            assert_eq!(
                result["nativeToolResults"],
                json!([{"tool":kind.trim_end_matches("_call"),"status":expected}])
            );
            assert_eq!(result["toolCalls"], json!([]));
        }
    }
}

fn hosted(status: &str, text: &str) -> Value {
    responses_wire::completed(&json!({"status":"completed", "output":[
        {"type":"web_search_call","id":"search","status":status,"action":{"type":"search","query":"synthetic fixture"}},
        {"type":"message","role":"assistant","content":[{"type":"output_text","text":text}]}
    ]})).unwrap()
}

#[test]
fn native_actions_require_observed_evidence_and_cannot_be_labelled_pure_reasoning() {
    for (status, basis, evidence, expected) in [
        ("completed", "reasoned", vec![], "unverified"),
        ("completed", "observed", vec!["$candidate"], "observed"),
        ("failed", "observed", vec!["$candidate"], "unverified"),
        ("in_progress", "observed", vec!["$candidate"], "unverified"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut kernel = start(
            dir.path(),
            None,
            vec![
                hosted(status, "candidate using hosted search"),
                review("accept", basis, evidence, ""),
            ],
            json!({}),
        );
        input(&mut kernel, "Answer using the requested search");
        let events = settle(&mut kernel);
        assert_eq!(replies(&events).len(), 1);
        assert_eq!(
            replies(&events)[0].payload["verification"]["basis"],
            expected,
            "{status}/{basis}"
        );
        assert!(
            !events.iter().any(|e| e.event_type == ce::TOOL_EXEC_STARTED),
            "hosted work must not be replayed as a local tool request"
        );
        kernel.shutdown();
    }
}

#[test]
fn unexpected_native_work_by_a_verifier_is_reported_not_accepted() {
    let verdict = review("accept", "reasoned", vec![], "")["review"].to_string();
    let dir = tempfile::tempdir().unwrap();
    let mut kernel = start(
        dir.path(),
        None,
        vec![text("private candidate"), hosted("completed", &verdict)],
        json!({}),
    );
    input(&mut kernel, "An explanation only");
    let events = settle(&mut kernel);
    assert_eq!(replies(&events).len(), 1);
    assert_eq!(
        replies(&events)[0].payload["verification"]["basis"],
        "unverified"
    );
    assert!(replies(&events)[0].payload["text"]
        .as_str()
        .unwrap()
        .contains("native"));
    kernel.shutdown();
}

#[test]
fn recovery_retains_native_evidence_without_repeating_hosted_work() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = dir.path().join("native.ledger");
    let mut kernel = start(
        dir.path(),
        Some(&ledger),
        vec![hosted("completed", "private candidate"), Value::Null],
        json!({}),
    );
    input(&mut kernel, "Use the requested hosted search");
    let before = settle(&mut kernel);
    assert!(replies(&before).is_empty());
    kernel.shutdown();
    let mut kernel = start(
        dir.path(),
        Some(&ledger),
        vec![
            text("a new candidate"),
            review("accept", "reasoned", vec![], ""),
        ],
        json!({}),
    );
    let restored = settle(&mut kernel);
    assert_eq!(asks(&before).len(), asks(&restored).len());
    input(&mut kernel, "Continue without rerunning the search");
    let after = settle(&mut kernel);
    assert_eq!(
        replies(&after)[0].payload["verification"]["basis"],
        "unverified"
    );
    let state = &after
        .iter()
        .rev()
        .find(|e| e.event_type == rl::DECISION)
        .unwrap()
        .payload["state"];
    assert_eq!(state["tool_calls"], 1);
    assert_eq!(state["evidence"][0]["kind"], "native_tool");
    assert!(state["evidence"][0]["usable"].as_bool().unwrap());
    kernel.shutdown();
}
