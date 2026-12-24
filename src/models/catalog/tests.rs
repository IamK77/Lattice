use super::*;
use crate::models::{add_to, load_from};

fn usable() -> Value {
    json!({"adapter":"openai","model":"synthetic","baseUrl":"https://example.invalid/v1","apiKeyEnv":"SYNTHETIC_KEY"})
}

fn with(field: &str, value: Value) -> Value {
    let mut spec = usable();
    if field == "apiKey" {
        spec.as_object_mut().unwrap().remove("apiKeyEnv");
    }
    spec[field] = value;
    spec
}

/// Everything but the offline scripts, which are not a service to talk to.
#[test]
fn every_adapter_has_a_name_that_people_read() {
    let mut named = API_FORMATS.map(|(id, _)| id).to_vec();
    named.push("scripted");
    named.sort();
    let mut adapters = ADAPTERS.to_vec();
    adapters.sort();
    assert_eq!(named, adapters);
    assert_eq!(api_name("anthropic"), "Anthropic Messages");
    assert_eq!(api_name("unknown"), "unknown");
}

#[test]
fn every_accepted_entry_loads_back_without_a_complaint() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("models.json");
    let accepted = [
        usable(),
        with("adapter", json!("anthropic")),
        with("adapter", json!("responses")),
        with("adapter", json!("interactions")),
        with("baseUrl", json!("http://localhost:11434/v1/")),
        with("apiKey", json!("synthetic-catalog-key")),
        with("model", json!("vendor/model name:free")),
    ];
    for (at, spec) in accepted.iter().enumerate() {
        add_to(&path, &format!("m{at}"), spec.clone()).unwrap();
    }
    let (entries, said) = load_from(&path);
    assert_eq!(said, Vec::<String>::new());
    assert_eq!(entries.len(), accepted.len());
    // Offline scripts have neither an address nor a key to check.
    add_to(&path, "offline", json!({"adapter":"scripted","model":"m"})).unwrap();
    assert!(load_from(&path).0.iter().any(|entry| entry.id == "offline"));
}

#[test]
fn an_unusable_new_entry_is_refused_and_the_file_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("models.json");
    // Entries already in the file are not re-judged, whatever they contain.
    let original = json!({"unknown":{"keep":true},"models":{
        "hand-written":{"adapter":"openai","model":"m","baseUrl":"example.invalid?old","apiKey":"[redacted]","note":"keep"}
    }})
    .to_string();
    std::fs::write(&path, &original).unwrap();
    let mut both = usable();
    both["apiKey"] = json!("synthetic-secret");
    let mut neither = usable();
    neither.as_object_mut().unwrap().remove("apiKeyEnv");
    let refused = [
        with("apiKey", json!("[redacted]")),
        with("apiKey", json!(" [redacted] ")),
        with("apiKey", json!("synthetic-secret\nsecond")),
        with("apiKeyEnv", json!("synthetic-secret")),
        with("apiKeyEnv", json!("1SYNTHETIC")),
        both,
        neither,
        with("adapter", json!("claude")),
        with("model", json!(" ")),
        with("model", json!("line\nbreak")),
        with("baseUrl", json!("")),
        with("baseUrl", json!("example.invalid/v1")),
        with("baseUrl", json!("file:///tmp/model")),
        with(
            "baseUrl",
            json!("https://example.invalid/v1\nsynthetic-secret"),
        ),
        with(
            "baseUrl",
            json!("https://example.invalid/v1 synthetic-secret"),
        ),
        with("baseUrl", json!("https://synthetic-secret@example.invalid")),
        with(
            "baseUrl",
            json!("https://example.invalid?key=synthetic-secret"),
        ),
        with(
            "baseUrl",
            json!("https://example.invalid/#synthetic-secret"),
        ),
        json!([]),
    ];
    for spec in refused {
        let problem = add_to(&path, "new", spec.clone()).expect_err(&spec.to_string());
        assert!(!problem.contains("synthetic-secret"), "{problem}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    }
    add_to(&path, "new", usable()).unwrap();
    let mut expected: Value = serde_json::from_str(&original).unwrap();
    expected["models"]["new"] = usable();
    let written: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(written, expected);
}

#[test]
fn a_repair_cannot_replace_a_key_with_another_unusable_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("models.json");
    let original = json!({"models":{"one":with("apiKey", json!("[redacted]"))}});
    std::fs::write(&path, original.to_string()).unwrap();
    let mut snapshot = Snapshot::read(&path).unwrap();
    for (field, value) in [
        ("apiKey", "[redacted]"),
        ("apiKey", "synthetic\tkey"),
        ("apiKeyEnv", "not-a-name"),
    ] {
        assert!(snapshot.credential("one", field, value).is_err());
        assert_eq!(snapshot.entry("one"), Some(&original["models"]["one"]));
    }
    snapshot
        .credential("one", "apiKey", "synthetic-key")
        .unwrap();
}

#[test]
fn repairing_only_a_credential_preserves_every_other_field() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("models.json");
    let original = json!({"unknown":{"keep":true},"models":{"one":{"model":"synthetic","apiKey":"old-fake-key","apiKeyEnv":"OLD","profile":{"custom":1},"note":"keep"},"broken":[1,2]}});
    std::fs::write(&path, original.to_string()).unwrap();
    let mut snapshot = Snapshot::read(&path).unwrap();
    snapshot.credential("one", "apiKeyEnv", "NEW").unwrap();
    snapshot.save().unwrap();
    let value: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let mut expected = original;
    expected["models"]["one"]
        .as_object_mut()
        .unwrap()
        .remove("apiKey");
    expected["models"]["one"]["apiKeyEnv"] = json!("NEW");
    assert_eq!(value, expected);
}

#[test]
fn stale_missing_or_existing_snapshots_never_overwrite_another_writer() {
    for exists in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("models.json");
        if exists {
            std::fs::write(&path, r#"{"models":{}}"#).unwrap();
        }
        let mut first = Snapshot::read(&path).unwrap();
        let mut stale = Snapshot::read(&path).unwrap();
        first.insert("first", usable()).unwrap();
        stale.insert("stale", usable()).unwrap();
        first.save().unwrap();
        let before = std::fs::read(&path).unwrap();
        assert!(stale.save().unwrap_err().contains("changed"));
        assert_eq!(std::fs::read(path).unwrap(), before);
    }
}

#[cfg(unix)]
#[test]
fn old_fixed_staging_name_is_never_touched_and_new_file_is_private() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("models.json");
    let old_stage = path.with_extension("json.writing");
    std::fs::write(&old_stage, "do not touch").unwrap();
    let mut snapshot = Snapshot::read(&path).unwrap();
    snapshot
        .insert("one", with("apiKey", json!("synthetic-secret")))
        .unwrap();
    snapshot.save().unwrap();
    assert_eq!(std::fs::read_to_string(old_stage).unwrap(), "do not touch");
    verify_private(&std::fs::File::open(path).unwrap()).unwrap();
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
}

#[cfg(unix)]
#[test]
fn private_mode_is_verified_before_credentials_can_be_written() {
    use std::os::unix::fs::PermissionsExt;
    let file = tempfile::NamedTempFile::new().unwrap();
    verify_private(file.as_file()).unwrap();
    std::fs::set_permissions(file.path(), std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(verify_private(file.as_file()).is_err());
    assert!(std::fs::read(file.path()).unwrap().is_empty());
}

#[test]
fn malformed_json_diagnostics_do_not_echo_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("models.json");
    std::fs::write(&path, "{\"apiKey\": SECRET_SENTINEL}").unwrap();
    let Err(error) = Snapshot::read(&path) else {
        panic!("must reject malformed catalog")
    };
    assert!(!error.contains("SECRET_SENTINEL"));
}

#[test]
fn damaged_preferences_are_not_destroyed_while_saving_default() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("preferences.json");
    for original in ["broken", "[]", "null"] {
        std::fs::write(&path, original).unwrap();
        assert!(crate::preferences::set_in(&path, "model", json!("one")).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    }
}
