use super::*;
use crate::EventLog;

/// Whether the cache counts as cold for a request this many seconds after the
/// one that `last` answered.
fn is_cold(last: Value, cache_read_name: &str, seconds: i64) -> bool {
    let mut log = EventLog::open(ce::core_event_decls(), "cold", None).unwrap();
    let mut append = |kind: &str, causes: &[&str], payload: Value| {
        log.append(EventDraft::new(kind, causes, payload), "fixture")
            .unwrap()
    };
    let request =
        json!({"model": "m", "input": {"parts": [], "fingerprint": "sha256:test"}, "tools": []});
    let asked = append(ce::MODEL_CALL_STARTED, &[], request.clone());
    let sent = append(ce::MODEL_CALL_STARTED, &[&asked.id], request.clone());
    append(ce::MODEL_CALL_COMPLETED, &[&sent.id], last);
    let mut ask = append(ce::MODEL_CALL_STARTED, &[], request);
    let began = crate::timestamp::parse(&sent.time).unwrap();
    ask.time = crate::timestamp::millis(began + jiff::SignedDuration::from_secs(seconds));

    let gate = ContextGate::from_config(Some(&json!({"profile": {
        "contextWindow": 1000, "usageFields": {"cacheRead": cache_read_name}}})));
    gate.cold_cache(&ask, &log.reader()).unwrap().is_some()
}

#[test]
fn what_was_read_and_written_and_when_tells_whether_the_cache_is_cold() {
    const NAME: &str = "cache_read_input_tokens";
    let ok = |usage: Value| json!({"status": "ok", "usage": usage});
    let messages = |read: u64, written: u64| {
        ok(json!({"input_tokens": 5, "cache_read_input_tokens": read,
                  "cache_creation_input_tokens": written}))
    };
    let chat = |cached: u64| {
        ok(json!({"prompt_tokens": 1000, "prompt_tokens_details": {"cached_tokens": cached}}))
    };
    let nested = "prompt_tokens_details.cached_tokens";
    let error = crate::components::model_common::error_info(
        "provider.unavailable",
        "API error 529: overloaded",
        "provider",
        true,
        true,
    );
    for (what, last, name, soon, later) in [
        ("too short to cache", messages(0, 0), NAME, true, true),
        ("just written", messages(0, 900), NAME, false, true),
        ("read and written", messages(900, 5), NAME, false, true),
        ("only read", messages(900, 0), NAME, false, true),
        (
            "under another name",
            messages(900, 0),
            "prompt_cache_hit_tokens",
            false,
            true,
        ),
        // These say nothing about writing, so time says nothing about them.
        ("chat, read", chat(900), nested, false, false),
        ("chat, not read", chat(0), nested, true, true),
        (
            "chat, under another name",
            chat(900),
            "prompt_cache_hit_tokens",
            true,
            true,
        ),
        ("no report", json!({"status": "ok"}), NAME, true, true),
        // Nothing was read. The prompt may be what was wrong, so a new one is
        // welcome at once.
        (
            "failed",
            json!({"status": "error", "error": error}),
            NAME,
            true,
            true,
        ),
        (
            "cancelled",
            json!({"status": "cancelled"}),
            NAME,
            true,
            true,
        ),
    ] {
        assert_eq!(is_cold(last.clone(), name, 10), soon, "{what}, soon");
        assert_eq!(
            is_cold(last.clone(), name, 299),
            soon,
            "{what}, just in time"
        );
        assert_eq!(is_cold(last, name, 301), later, "{what}, later");
    }
}

/// The clock may be set back in between.
#[test]
fn a_request_from_before_the_last_one_finds_the_cache_warm() {
    let usage = json!({"input_tokens": 5, "cache_creation_input_tokens": 900});
    let last = json!({"status": "ok", "usage": usage});
    assert!(!is_cold(last, "cache_read_input_tokens", -3600));
}

#[test]
fn a_conversation_that_has_not_begun_has_nothing_in_the_cache() {
    let mut log = EventLog::open(ce::core_event_decls(), "cold", None).unwrap();
    let request =
        json!({"model": "m", "input": {"parts": [], "fingerprint": "sha256:test"}, "tools": []});
    let ask = log
        .append(
            EventDraft::new(ce::MODEL_CALL_STARTED, &[], request),
            "fixture",
        )
        .unwrap();
    let gate = ContextGate::from_config(None);
    assert_eq!(gate.cold_cache(&ask, &log.reader()), Ok(Some(0)));
}
