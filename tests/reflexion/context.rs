use super::*;
use lattice::components::{context_gate, model_common, responses_model};

#[test]
fn manual_compaction_preserves_phase_constraints_and_real_published_context() {
    let dir = tempfile::tempdir().unwrap();
    let mut kernel = start_with(
        dir.path(),
        None,
        vec![
            text("First public answer"),
            review("accept", "reasoned", vec![], ""),
            text("Second public answer"),
            review("accept", "reasoned", vec![], ""),
        ],
        json!({}),
        json!({
            "ctx":{"profile":{"contextWindow":128000,"usageFields":{"input":"prompt_tokens"}},"ratio":1.0,"keepRecentParts":1,"minCondense":1,"condense":true,"nativeCompaction":false},
            "cmodel":{"script":[{"status":"ok","purpose":context_gate::CONDENSE_PURPOSE,"text":"Done: explained the first topic\nState: no tools used\nOpen: next question\nFacts: condensed fixture"}]}
        }),
    );
    input(&mut kernel, "first-material-covered-by-summary");
    let first = settle(&mut kernel);
    let first_user = first
        .iter()
        .find(|e| e.event_type == ce::USER_MESSAGE)
        .unwrap()
        .id
        .clone();
    kernel.injector("ui").emit(
        "answer",
        EventDraft::new(
            ce::EXTERNAL_INPUT,
            &[],
            json!({"channel":context_gate::COMPACT_CHANNEL}),
        ),
    );
    let compacted = settle(&mut kernel);
    assert_eq!(
        asks(&compacted).len(),
        2,
        "compaction must not advance the workflow"
    );
    assert_eq!(replies(&compacted).len(), 1);
    let summary = compacted
        .iter()
        .find(|e| e.event_type == context_gate::SUMMARY)
        .expect("manual compaction produced an accepted summary");
    input(&mut kernel, "second-material-must-survive");
    let events = settle(&mut kernel);
    let request = latest_request(&events);
    assert_eq!(request.payload["presentation"], "hidden");
    let original_tools = &latest_request(&first).payload["tools"];
    assert!(!original_tools.is_null() && original_tools != &json!([]));
    assert_eq!(&request.payload["tools"], original_tools);
    assert_eq!(request.payload["toolChoice"], "none");
    assert!(request.payload.get("purpose").is_none());
    let parts = request.payload["input"]["parts"].as_array().unwrap();
    model_common::verify_fingerprint(parts, request.payload["input"]["fingerprint"].as_str())
        .unwrap();
    assert_eq!(
        parts
            .iter()
            .filter(|p| p["digest"]["of"] == summary.id)
            .count(),
        1
    );
    for covered in summary.payload["covers"].as_array().unwrap() {
        assert!(!parts.iter().any(|p| &p["event"] == covered));
    }
    let material = serde_json::to_string(
        &responses_model::materialize(
            parts,
            &kernel.log().reader(),
            None,
            "scripted",
            "http://local",
        )
        .unwrap(),
    )
    .unwrap();
    assert!(material.contains("condensed fixture"));
    assert!(material.contains("second-material-must-survive"));
    assert!(material.contains("Second public answer"));
    assert!(material.contains("An inventory entry is not the result body"));
    assert!(request.payload["system"]
        .as_str()
        .unwrap()
        .contains("Test system rules"));
    assert!(
        kernel.log().get(&first_user).unwrap().is_some(),
        "compaction must retain the original ledger"
    );
    assert_eq!(replies(&events).len(), 2);
    assert_eq!(
        events
            .iter()
            .filter(|e| e.source == "cmodel" && e.event_type == ce::MODEL_CALL_COMPLETED)
            .count(),
        1
    );
    kernel.shutdown();
}

#[test]
fn failed_or_cancelled_verification_can_switch_models_without_releasing_stale_candidates() {
    for component_fault in [false, true] {
        let settle = |kernel: &mut Kernel, stale_attempt: bool| {
            kernel.run_until_quiescent().unwrap();
            let events = kernel.log().replay(1).unwrap();
            let faults: Vec<_> = events
                .iter()
                .filter(|e| matches!(e.event_type.as_str(), ce::ERROR | ce::COMPONENT_CRASHED))
                .collect();
            let mut expected = vec![];
            if component_fault {
                expected.push("core.component_failed");
            }
            if stale_attempt {
                expected.push("core.cause_not_witnessed");
            }
            assert_eq!(
                faults
                    .iter()
                    .map(|e| e.payload["code"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                expected,
                "{faults:?}"
            );
            events
        };
        let dir = tempfile::tempdir().unwrap();
        let mut kernel = start_with(
            dir.path(),
            None,
            vec![
                write("write-before-cancel", "before cancellation"),
                text("old private candidate"),
                if component_fault {
                    json!({"fail":"fixture verifier failed"})
                } else {
                    json!({"status":"cancelled"})
                },
            ],
            json!({}),
            json!({"ctx":{"system":"Test system rules for {model}"}}),
        );
        input(&mut kernel, "Write a file, then verify it");
        let before = settle(&mut kernel, false);
        let old_request = latest_request(&before).clone();
        assert_eq!(old_request.payload["presentation"], "hidden");
        assert_eq!(replies(&before).len(), 1);
        let wires = serde_json::to_value(&kernel.assembly().wires).unwrap();
        let verdict = review("accept", "reasoned", vec![], "")["review"].to_string();
        kernel
            .replace(
                "model",
                scripted_model::NAME,
                Some(json!({"script":[text("The new model can answer"), text(&verdict)]})),
                "the person selected a replacement model",
                &[],
            )
            .unwrap();
        kernel
            .replace(
                "cmodel",
                scripted_model::NAME,
                Some(json!({"script":[]})),
                "replace the associated compactor",
                &[],
            )
            .unwrap();
        kernel.injector("ui").emit(
            "answer",
            EventDraft::new(
                ce::EXTERNAL_INPUT,
                &[],
                json!({"channel":context_gate::MODEL_CHANNEL,"model":"the-second-model"}),
            ),
        );
        let cancelled = settle(&mut kernel, false);
        assert_eq!(replies(&cancelled).len(), 1);
        assert_eq!(replies(&cancelled)[0].payload["cancelled"], true);
        assert_eq!(
            replies(&cancelled)[0].payload["verification"]["basis"],
            "unverified"
        );
        assert_eq!(
            serde_json::to_value(&kernel.assembly().wires).unwrap(),
            wires
        );
        // A new instance cannot claim to have witnessed the old request.
        answer(&mut kernel, &old_request, text(&verdict));
        let refused = settle(&mut kernel, true);
        assert!(refused.iter().any(|e| e.event_type == ce::ERROR
            && e.payload["code"] == "core.cause_not_witnessed"
            && e.payload["detail"]["cause"] == old_request.id));
        assert_eq!(
            replies(&refused).len(),
            1,
            "the stale verifier cannot publish a candidate"
        );
        input(&mut kernel, "A new pure explanation, please");
        let events = settle(&mut kernel, true);
        assert_eq!(replies(&events).len(), 2);
        assert_eq!(
            replies(&events)[1].payload["text"],
            "The new model can answer"
        );
        assert_eq!(
            replies(&events)[1].payload["verification"]["basis"],
            "reasoned"
        );
        assert!(latest_request(&events).payload["system"]
            .as_str()
            .unwrap()
            .contains("the-second-model"));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("answer.txt")).unwrap(),
            "before cancellation"
        );
        kernel.shutdown();
    }
}
