//! `schemas/mcp_servers.json` and `schemas/mcp_lock.json` say the same as the
//! code that reads and writes the files.

use lattice::mcp::config::{self, Confirmed, ConfirmedTool, Files, Server, State};
use lattice::mcp::Era;
use serde_json::{json, Value};

fn schema(text: &str) -> jsonschema::Validator {
    jsonschema::validator_for(&serde_json::from_str(text).unwrap()).unwrap()
}

fn servers() -> jsonschema::Validator {
    schema(include_str!("../schemas/mcp_servers.json"))
}

fn lock() -> jsonschema::Validator {
    schema(include_str!("../schemas/mcp_lock.json"))
}

#[test]
fn an_entry_is_right_for_the_schema_exactly_when_it_is_for_lattice() {
    let schema = servers();
    let with = |field: &str, value: Value| json!({"command": "x", field: value});
    let right = [
        json!({"command": "npx"}),
        json!({"type": "stdio", "command": "npx", "args": ["-y", "a b", ""], "env": {"A": "1", "b.c": ""},
            "cwd": ".", "allow": ["get", "list_*", "*"], "disabled": false, "timeoutSeconds": 1}),
        with("timeoutSeconds", json!(3600)),
        with("cwd", json!("${HOME}/x")),
        with(
            "args",
            json!(["${A}${B_2}", "costs $5", "$", "$$", "{x}", "~"]),
        ),
    ];
    let wrong = [
        json!({}),
        json!("npx"),
        json!({"command": ""}),
        json!({"command": " "}),
        json!({"command": 5}),
        json!({"command": "~/x"}),
        json!({"command": "${}"}),
        with("made_up", json!(1)),
        with("timeout_seconds", json!(5)),
        with("type", json!("sse")),
        with("type", json!("http")),
        with("type", json!("streamable-http")),
        with("type", json!("made up")),
        json!({"url": "https://example.com"}),
        json!({"type": "http", "url": "https://example.com"}),
        with("url", json!("https://example.com")),
        with("args", json!("-y")),
        with("args", json!([1])),
        with("args", json!(["${A:-b}"])),
        with("args", json!(["${A"])),
        with("args", json!(["$${A-}"])),
        with("args", json!(["a\u{0}b"])),
        with("env", json!({"A": 1})),
        with("env", json!({"": "x"})),
        with("env", json!({"A=B": "x"})),
        with("env", json!({"A": "${1}"})),
        with("env", json!({"A": "${B C}"})),
        with("cwd", json!("~")),
        with("cwd", json!("~/x")),
        with("allow", json!("*")),
        with("allow", json!([""])),
        with("allow", json!(["a*b"])),
        with("allow", json!(["**"])),
        with("disabled", json!("yes")),
        with("timeoutSeconds", json!(0)),
        with("timeoutSeconds", json!(3601)),
        with("timeoutSeconds", json!(-1)),
        with("timeoutSeconds", json!(1.5)),
        with("timeoutSeconds", json!("5")),
    ];
    let valid = |entry: &Value| schema.is_valid(&json!({"mcpServers": {"a": entry}}));
    for entry in &right {
        assert!(valid(entry), "schema: {entry}");
        Server::read(entry).unwrap_or_else(|error| panic!("{entry}: {error}"));
    }
    for entry in &wrong {
        assert!(!valid(entry), "schema: {entry}");
        assert!(Server::read(entry).is_err(), "{entry}");
    }
}

#[test]
fn a_name_is_right_for_the_schema_exactly_when_it_is_for_lattice() {
    let schema = servers();
    let longest = "a".repeat(24);
    let too_long = "a".repeat(25);
    for (name, right) in [
        ("a", true),
        ("0", true),
        ("My-server_2", true),
        ("a-", true),
        (&longest[..23], true),
        (&longest, true),
        (&too_long, false),
        ("", false),
        ("a__b", false),
        ("a_", false),
        ("_a", false),
        ("-a", false),
        ("a b", false),
        ("a.b", false),
        ("ä", false),
        ("a\n", false),
    ] {
        let document = json!({"mcpServers": {name: {"command": "x"}}});
        assert_eq!(schema.is_valid(&document), right, "schema: {name:?}");
        assert_eq!(config::check_name(name).is_ok(), right, "{name:?}");
    }
}

fn confirmed(era: Era) -> Confirmed {
    let offered_as = "mcp__db__run_query".to_owned();
    Confirmed {
        era,
        tools: vec![ConfirmedTool {
            name: "run.query".into(),
            declaration: json!({"name": offered_as, "description": "d", "parameters": {}, "effects": {}}),
            offered_as,
            said_to_be_read_only: true,
            fingerprint: format!("sha256:{}", "0".repeat(64)),
        }],
    }
}

#[test]
fn what_lattice_writes_is_right_for_both_schemas_and_reads_back() {
    let home = tempfile::tempdir().unwrap();
    let files = Files(home.path().join(".lattice"));
    let entry =
        json!({"command": "npx", "args": ["-y", "db@1"], "allow": ["run.*"], "timeoutSeconds": 5});
    config::add(&files, "db", &entry, &confirmed(Era::Greeting)).unwrap();
    let launch = Server::read(&entry).unwrap().launch;
    config::confirm(&files, "db", &launch, &confirmed(Era::Stateless)).unwrap();

    let read = |path| -> Value { serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap() };
    let (written, recorded) = (read(files.servers()), read(files.record()));
    assert!(servers().is_valid(&written), "{written}");
    assert!(lock().is_valid(&recorded), "{recorded}");
    assert_eq!(written, json!({"mcpServers": {"db": entry}}));

    let entries = config::load(&files).unwrap();
    let State::Ready {
        server,
        confirmed: now,
    } = &entries[0].state
    else {
        panic!("{entries:?}");
    };
    assert_eq!(now, &confirmed(Era::Stateless));
    assert!(server.allows("run.query") && !server.allows("walk"));
    assert_eq!(server.timeout.as_secs(), 5);
}

#[test]
fn a_file_of_another_form_is_wrong_for_the_schemas_and_an_error_for_lattice() {
    let home = tempfile::tempdir().unwrap();
    let files = Files(home.path().into());
    let good = json!({"mcpServers": {"a": {"command": "x"}}});
    for wrong in [
        json!([]),
        json!({"servers": {}}),
        json!({"mcpServers": []}),
        json!({"mcpServers": 1}),
    ] {
        assert!(!servers().is_valid(&wrong), "{wrong}");
        std::fs::write(files.servers(), wrong.to_string()).unwrap();
        assert!(config::load(&files).is_err(), "{wrong}");
    }
    std::fs::write(files.servers(), good.to_string()).unwrap();
    let record = json!({"launch": "x", "era": "greeting", "tools": []});
    for wrong in [
        json!([]),
        json!({"v": 2, "servers": {}}),
        json!({"servers": {}}),
        json!({"v": 1, "servers": []}),
        json!({"v": 1, "servers": {"a": {}}}),
        json!({"v": 1, "servers": {"a": {"launch": "x", "era": "made up", "tools": []}}}),
        json!({"v": 1, "servers": {"a": {"launch": "x", "era": "greeting", "tools": [{}]}}}),
    ] {
        assert!(!lock().is_valid(&wrong), "{wrong}");
        std::fs::write(files.record(), wrong.to_string()).unwrap();
        let error = config::load(&files).unwrap_err();
        assert!(error.contains("mcp.lock.json"), "{error}");
    }
    // Lattice compares a fingerprint and does not look at its form
    assert!(!lock().is_valid(&json!({"v": 1, "servers": {"a": record}})));
}
