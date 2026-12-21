use super::*;
use std::io::Read;

#[test]
fn probe_journals_never_append_to_an_existing_config_file() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("setup-tests.jsonl");
    let original = r#"{"models":{"keep":{}}}"#;
    std::fs::write(&config, original).unwrap();
    let wrong_location = HttpTest::new(config.clone());
    assert!(wrong_location.new_record().is_err());
    assert_eq!(std::fs::read_to_string(&config).unwrap(), original);
    let probe = HttpTest::new(dir.path().join("setup-tests"));
    let mut first = probe.new_record().unwrap();
    HttpTest::record(&mut first, &json!({"phase":"requested"})).unwrap();
    let _second = probe.new_record().unwrap();
    assert_eq!(
        std::fs::read_dir(dir.path().join("setup-tests"))
            .unwrap()
            .count(),
        2
    );
    assert_eq!(std::fs::read_to_string(config).unwrap(), original);
}

fn entry(base: String) -> Entry {
    Entry {
        id: "probe".into(),
        adapter: "openai".into(),
        model: "synthetic".into(),
        base_url: base,
        key_env: "LATTICE_SYNTHETIC_PROBE_KEY".into(),
        profile: None,
    }
}

#[test]
fn each_protocol_has_an_explicit_small_request_and_strict_success_shape() {
    let mut e = entry("https://example.invalid/v1".into());
    let (url, body) = request(&e).unwrap();
    assert_eq!(url, "https://example.invalid/v1/chat/completions");
    assert_eq!(body["max_tokens"], 32);
    assert!(body.get("tools").is_none());
    assert!(!valid_response("openai", &json!({"choices":[]})));
    assert!(valid_response(
        "openai",
        &json!({"choices":[{"message":{"content":"OK"},"finish_reason":"stop"}]})
    ));
    assert!(!valid_response(
        "openai",
        &json!({"choices":[{"message":{"content":"O"},"finish_reason":"length"}]})
    ));
    e.adapter = "responses".into();
    assert_eq!(request(&e).unwrap().1["store"], false);
    assert!(!valid_response(
        "responses",
        &json!({"status":"incomplete","output":[]})
    ));
    e.adapter = "anthropic".into();
    e.base_url = "https://example.invalid".into();
    assert_eq!(
        request(&e).unwrap().0,
        "https://example.invalid/v1/messages"
    );
}

#[test]
fn responses_probe_matches_runtime_storage_fields_and_single_object_content() {
    for (base, store) in [
        ("https://api.minimax.cn/v1", false),
        ("https://api.minimax.io/v1", false),
        ("https://api.moonshot.cn/v1", false),
        ("https://api.moonshot.ai/v1", false),
        ("https://ark.cn-beijing.volces.com/api/v3", true),
        ("https://open.bigmodel.cn/api/v1", true),
        ("https://dashscope.aliyuncs.com/compatible-mode/v1", true),
    ] {
        let mut e = entry(base.into());
        e.adapter = "responses".into();
        assert_eq!(
            request(&e).unwrap().1.get("store"),
            store.then_some(&Value::Bool(false))
        );
    }
    let mut reply = json!({"status":"completed","output":[{"type":"message","content":{"type":"output_text","text":"OK"}}]});
    assert!(valid_response("responses", &reply));
    reply["status"] = json!("incomplete");
    assert!(!valid_response("responses", &reply));
    reply["status"] = json!("completed");
    reply["output"][0]["content"] = json!(42);
    assert!(!valid_response("responses", &reply));
}

#[test]
fn failed_http_test_sends_once_and_journals_no_credential_or_response_body() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut bytes = Vec::new();
        let mut buffer = [0; 4096];
        loop {
            let n = stream.read(&mut buffer).unwrap();
            assert!(n > 0);
            bytes.extend_from_slice(&buffer[..n]);
            if let Some(header_end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                let header = String::from_utf8_lossy(&bytes[..header_end]);
                let length: usize = header
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length: ")
                            .map(str::to_owned)
                    })
                    .unwrap()
                    .parse()
                    .unwrap();
                if bytes.len() >= header_end + 4 + length {
                    break;
                }
            }
        }
        assert!(String::from_utf8_lossy(&bytes).contains("Bearer SYNTHETIC_PROBE_SECRET"));
        let body = "upstream might echo SYNTHETIC_PROBE_SECRET";
        write!(
            stream,
            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .unwrap();
        listener.set_nonblocking(true).unwrap();
        listener
    });
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("setup-tests.jsonl");
    std::env::set_var("LATTICE_SYNTHETIC_PROBE_KEY", "SYNTHETIC_PROBE_SECRET");
    let mut probe = HttpTest::new(path.clone());
    let error = probe.test(&entry(format!("http://{address}"))).unwrap_err();
    assert!(error.contains("503"));
    let listener = server.join().unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    let files: Vec<_> = std::fs::read_dir(path)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1);
    let journal = std::fs::read_to_string(&files[0]).unwrap();
    assert!(!journal.contains("SYNTHETIC_PROBE_SECRET"));
    assert!(!journal.contains("upstream might echo"));
    let records: Vec<Value> = journal
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0]["attempt"], records[1]["attempt"]);
    assert_eq!(records[1]["ok"], false);
}

#[test]
fn interactions_probe_is_stateless_and_requires_completed_model_text() {
    let mut e = entry("https://example.invalid/v1beta/".into());
    e.adapter = "interactions".into();
    let (url, body) = request(&e).unwrap();
    assert_eq!(url, "https://example.invalid/v1beta/interactions");
    assert_eq!(body["store"], false);
    assert_eq!(body["stream"], false);
    assert!(body.get("tools").is_none());
    let mut reply = json!({"status":"completed","steps":[
        {"type":"thought","signature":"sig"},
        {"type":"model_output","content":[{"type":"text","text":"OK"}]}]});
    assert!(valid_response("interactions", &reply));
    reply["status"] = json!("incomplete");
    assert!(!valid_response("interactions", &reply));
    reply["status"] = json!("completed");
    reply["steps"] = json!([{"type":"thought","signature":"sig"}]);
    assert!(!valid_response("interactions", &reply));
    // The legacy `outputs` field is not a completed answer.
    assert!(!valid_response(
        "interactions",
        &json!({"status":"completed","outputs":[{"type":"text","text":"OK"}]})
    ));
}

#[test]
fn interactions_http_probe_authenticates_with_the_google_key_header() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut bytes = Vec::new();
        let mut buffer = [0; 4096];
        let request = loop {
            let n = stream.read(&mut buffer).unwrap();
            assert!(n > 0);
            bytes.extend_from_slice(&buffer[..n]);
            let text = String::from_utf8_lossy(&bytes).to_string();
            if let Some(header_end) = text.find("\r\n\r\n") {
                let length: usize = text[..header_end]
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length: ")
                            .map(str::to_owned)
                    })
                    .unwrap()
                    .parse()
                    .unwrap();
                if bytes.len() >= header_end + 4 + length {
                    break text;
                }
            }
        };
        let body = r#"{"status":"completed","steps":[{"type":"model_output","content":[{"type":"text","text":"OK"}]}]}"#;
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .unwrap();
        request
    });
    let dir = tempfile::tempdir().unwrap();
    std::env::set_var(
        "LATTICE_SYNTHETIC_INTERACTIONS_KEY",
        "SYNTHETIC_GOOGLE_SECRET",
    );
    let mut e = entry(format!("http://{address}/v1beta"));
    e.adapter = "interactions".into();
    e.key_env = "LATTICE_SYNTHETIC_INTERACTIONS_KEY".into();
    HttpTest::new(dir.path().join("setup-tests"))
        .test(&e)
        .unwrap();
    let request = server.join().unwrap();
    let lower = request.to_ascii_lowercase();
    assert!(lower.starts_with("post /v1beta/interactions http/1.1\r\n"));
    assert!(lower.contains("x-goog-api-key: synthetic_google_secret\r\n"));
    assert!(!lower.contains("authorization:"));
}
