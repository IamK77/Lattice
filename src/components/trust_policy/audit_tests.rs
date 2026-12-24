use super::*;

#[test]
fn malformed_grants_are_preserved_and_reported() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("grants.json");
    std::fs::write(&path, "not json").unwrap();
    let policy = TrustPolicy::from_config(Some(&json!({"grants": path})));
    assert!(policy
        .record_grant("k", "code", &json!({}), "test", "user")
        .is_err());
    assert_eq!(std::fs::read_to_string(path).unwrap(), "not json");
}

#[test]
fn concurrent_grants_keep_both_updates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("grants.json");
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let handles: Vec<_> = ["a", "b"]
        .into_iter()
        .map(|key| {
            let barrier = barrier.clone();
            let policy = TrustPolicy::from_config(Some(&json!({"grants": path})));
            std::thread::spawn(move || {
                barrier.wait();
                policy
                    .record_grant(key, "code", &json!({}), "test", "user")
                    .unwrap();
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
    let policy = TrustPolicy::from_config(Some(&json!({"grants": path})));
    assert!(policy.granted("a", &json!({})));
    assert!(policy.granted("b", &json!({})));
}

#[test]
fn the_summary_names_what_the_call_would_install() {
    let code = "# https://example.com/a/tool\nimport sys";
    let written = |name: &str| format!("written by the model, to be installed as {name}");
    for arguments in [
        json!({"instance": "counter", "tool_name": "Count", "handler": code}),
        json!({"instance": "counter", "tool_name": "Count", "source": code}),
        json!({"instance": "counter", "handler": code, "source": "https://example.com"}),
    ] {
        let summary = admission_summary("InstallComponent", &arguments);
        let expected = format!("InstallComponent: {}", written("\"counter\""));
        assert_eq!(summary, expected, "{arguments}");
    }
    // One line, and it shows that there is more.
    let long = "x\n".repeat(500);
    let summary = admission_summary("InstallComponent", &json!({"instance": long}));
    assert!(!summary.contains('\n') && summary.len() < 200, "{summary}");
    assert!(summary.ends_with("\"…"), "{summary}");
    // It calls a component without a name `tool`.
    let summary = admission_summary("InstallComponent", &json!({"tool_name": "Count"}));
    assert!(summary.ends_with(&written("\"tool\"")), "{summary}");

    // These two fetch what they install, whatever else the call says.
    for tool in ["InstallComponentFrom", "InstallSkill"] {
        let arguments = json!({"source": "/somewhere", "handler": code, "instance": "counter"});
        let summary = admission_summary(tool, &arguments);
        assert_eq!(summary, format!("{tool}: /somewhere"));
    }
}
