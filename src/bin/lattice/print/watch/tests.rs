use super::*;

fn event(kind: &str, source: &str, payload: Value) -> EventEnvelope {
    serde_json::from_value(json!({"v": 1, "id": "ev_1_a", "seq": 1, "stream": "s",
        "time": "2026-01-01T00:00:00.000Z", "type": kind, "source": source,
        "causes": [], "payload": payload}))
    .unwrap()
}

#[test]
fn a_turn_that_cannot_end_is_noticed() {
    let failed = |component: &str| {
        let detail = json!({"component": component});
        let payload = json!({"code": "core.component_failed", "message": "why", "detail": detail});
        event(ce::ERROR, "core", payload)
    };
    let crashed = |component: &str| {
        let payload = json!({"component": component, "detail": "why"});
        event(ce::COMPONENT_CRASHED, "core", payload)
    };
    for component in ON_THE_WAY {
        for event in [failed(component), crashed(component)] {
            let problem = Watch::default().observe(&event).unwrap();
            assert!(problem.contains(component) && problem.contains("why"));
        }
    }
    // A call to a tool that is gone gets an outcome, and the turn goes on
    for event in [failed("fs"), crashed("shell")] {
        assert_eq!(Watch::default().observe(&event), None);
    }
    let budget = json!({"code": "core.dispatch_budget_exceeded", "message": "m", "detail": {}});
    assert!(Watch::default()
        .observe(&event(ce::ERROR, "core", budget))
        .is_some());
    for question in [
        operation_policy::AUTH_REQUESTED,
        trust_policy::AUTH_REQUESTED,
    ] {
        let problem = Watch::default().observe(&event(question, "gate", json!({})));
        assert!(problem.unwrap().contains("`gate` asks"));
    }
}

#[test]
fn a_task_that_was_not_accepted_is_noticed_and_later_errors_are_not_mistaken_for_it() {
    let refused =
        json!({"code": "core.audit_rejected", "message": "m", "detail": {"source": "ui"}});
    let refused = event(ce::ERROR, "core", refused);
    let mut watch = Watch::default();
    assert!(watch.observe(&refused).is_some());
    watch.observe(&event(ce::USER_MESSAGE, "ui", json!({"text": "x"})));
    assert_eq!(watch.task.as_deref(), Some("ev_1_a"));
    assert_eq!(watch.observe(&refused), None);
}

#[test]
fn usage_adds_up_and_stays_unknown_where_nobody_said() {
    let mut watch = Watch::default();
    let nothing = json!({"input": null, "cacheRead": null, "output": null});
    assert_eq!(watch.usage(), nothing);
    for usage in [
        json!({"input_tokens": 10, "cache_read_input_tokens": 90, "output_tokens": 1}),
        json!({"input_tokens": 5, "cache_read_input_tokens": 0, "output_tokens": 2}),
        Value::Null,
    ] {
        let payload = json!({"status": "ok", "usage": usage});
        watch.observe(&event(ce::MODEL_CALL_COMPLETED, "model", payload));
    }
    let sum = json!({"input": 105, "cacheRead": 90, "output": 3});
    assert_eq!(watch.usage(), sum);
}

/// The model may call a tool by any name, and a log may give one a meaning.
#[test]
fn only_what_does_not_exist_is_reported_as_not_offered() {
    let mut watch = Watch::new(Map::new(), ["Read".to_string()].into());
    let long = format!("X\n::error::{}", "y".repeat(500));
    for tool in ["Read", lattice::DEFERRED_DISPATCHER, &long] {
        let request = json!({"call": tool, "tool": tool, "arguments": {}});
        watch.observe(&event(ce::TOOL_EXEC_STARTED, "loop", request));
        let gone = json!({"by": "no_provider", "tool": tool, "call": tool});
        watch.observe(&event(ce::INTERRUPTED, "core", gone));
    }
    assert_eq!(watch.denied.len(), 1, "{:?}", watch.denied);
    let name = watch.denied[0]["tool"].as_str().unwrap();
    assert!(
        !name.contains('\n') && name.chars().count() == NAME + 1,
        "{name}"
    );
}

#[test]
fn a_summary_is_one_short_line() {
    let long = format!("echo a\n\u{1b}[31m{}", "é".repeat(SUMMARY));
    let line = summary(&json!({"command": long}));
    assert_eq!(line.chars().count(), SUMMARY + 1);
    assert!(line.ends_with('…') && !line.contains(char::is_control));
    assert_eq!(
        summary(&json!({"path": "é".repeat(SUMMARY)}))
            .chars()
            .count(),
        SUMMARY
    );
    assert_eq!(summary(&json!({"else": 1})), "");
}
