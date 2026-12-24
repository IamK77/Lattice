//! What a person gets to know while an adapter tries again. When it stops
//! trying is tested with a virtual clock in model_http.
use super::*;

fn heard() -> (NoticeProbe, Arc<Mutex<Vec<Value>>>, mpsc::Receiver<()>) {
    let notes: Arc<Mutex<Vec<Value>>> = Arc::default();
    let (chunk_received, first) = mpsc::channel();
    let probe = NoticeProbe {
        notes: Arc::clone(&notes),
        chunk_received,
    };
    (probe, notes, first)
}

/// What the notices say about this service. They have nothing else but the call.
fn told(notes: &Mutex<Vec<Value>>, service: &str) -> Vec<String> {
    let notes = notes.lock().unwrap();
    let about = |text: &&str| text.contains(service);
    let notes = notes.iter().filter_map(|note| {
        let text = note["note"].as_str().filter(about)?;
        assert_eq!(note.as_object().unwrap().len(), 2, "{note}");
        assert!(note["call"].is_string());
        Some(text.to_string())
    });
    notes.collect()
}

#[test]
fn each_retry_is_told_and_nothing_of_it_is_recorded() {
    ensure_key();
    // While a summary is written, the person waits as well.
    for purpose in [None, Some("context.condense")] {
        for candidate in transport_candidates() {
            let name = candidate.manifest.name.clone();
            let (url, _, _) = fake_api(vec![
                Canned::Status(503),
                Canned::Status(429),
                Canned::DisconnectBeforeResponse,
                Canned::Sse(happy_sse(&name)),
            ]);
            let (probe, notes, _first) = heard();
            let dir = tempfile::tempdir().unwrap();
            let ledger = dir.path().join("ledger.jsonl");
            let options = KernelOptions {
                log_file: Some(ledger.clone()),
                ..KernelOptions::default()
            };
            let payload =
                run_call_recorded(candidate, &url, None, None, purpose, options, Some(probe));
            assert_eq!(payload["status"], "ok", "{name}: {payload}");
            let service = url.strip_prefix("http://").unwrap();
            let words = told(&notes, service);
            assert_eq!(words.len(), 4, "{name}: {words:?}");
            assert_eq!(
                words[0],
                format!("{service} answered 503 Service Unavailable. Trying again in 200ms (retry 1 of 10)")
            );
            assert_eq!(
                words[1],
                format!("{service} answered 429 Too Many Requests. Trying again in 400ms (retry 2 of 10)")
            );
            let dropped = format!("{service} did not answer: ");
            assert!(words[2].starts_with(&dropped), "{words:?}");
            assert_eq!(words[3], format!("{service} answers now"));
            let recorded = std::fs::read_to_string(&ledger).unwrap();
            assert!(!recorded.contains("Trying again"), "{name}");
        }
    }
}

#[test]
fn a_service_that_cannot_be_reached_is_told_at_once_and_waiting_can_be_stopped() {
    ensure_key();
    for candidate in transport_candidates() {
        let name = candidate.manifest.name.clone();
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let service = closed.local_addr().unwrap();
        drop(closed);
        let (probe, notes, first) = heard();
        let began = std::time::Instant::now();
        let payload = run_call_recorded(
            candidate,
            &format!("http://{service}"),
            Some(first),
            None,
            None,
            KernelOptions::default(),
            Some(probe),
        );
        assert_eq!(payload["status"], "cancelled", "{name}: {payload}");
        assert!(began.elapsed() < Duration::from_secs(5), "{name}");
        let words = told(&notes, &service.to_string());
        let expected = format!(
            "cannot reach {service}: Connection refused. \
             Trying again in 200ms (retry 1, for a minute at most)"
        );
        assert_eq!(words[0], expected, "{name}");
    }
}
