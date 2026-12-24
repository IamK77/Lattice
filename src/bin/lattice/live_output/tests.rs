use super::*;
use serde_json::json;

fn populated() -> LiveOutput {
    let mut live = LiveOutput::default();
    assert_eq!(
        live.notice(&json!({"phase":"reasoning", "chunk":"thought"})),
        None
    );
    assert_eq!(live.notice(&json!({"chunk":"reply"})), None);
    live
}

#[test]
fn notices_route_only_foreground_chunks_and_preserve_receipt_precedence() {
    let mut live = populated();
    for payload in [
        json!({"purpose":"condense","chunk":"hidden"}),
        json!({"purpose":null,"chunk":"hidden","note":"hidden"}),
        json!({"phase":null,"chunk":"hidden","note":"hidden"}),
        json!({"phase":"other","chunk":"hidden","note":"hidden"}),
        json!({"chunk":"","note":"hidden"}),
    ] {
        assert_eq!(live.notice(&payload), None);
    }
    assert_eq!(live.reply(), "reply");
    assert_eq!(live.thinking(), "thought");
    assert_eq!(
        live.notice(&json!({"chunk":7,"note":"receipt"})),
        Some("receipt")
    );
    assert_eq!(
        live.notice(&json!({"phase":"reasoning","note":"receipt"})),
        Some("receipt")
    );
    live.notice(&json!({"chunk":" tail"}));
    live.notice(&json!({"phase":"reasoning","chunk":" tail"}));
    assert_eq!(live.reply(), "reply tail");
    assert_eq!(live.thinking(), "thought tail");
}

#[test]
fn cards_replace_exactly_the_channels_they_commit() {
    for thinking in [false, true] {
        for reply in [false, true] {
            let mut live = populated();
            live.card_landed(lattice::view::CommittedText { thinking, reply });
            assert_eq!(live.reply(), if reply { "" } else { "reply" });
            assert_eq!(live.thinking(), if thinking { "" } else { "thought" });
        }
    }
    let mut live = populated();
    assert_eq!(live.take_unfinished(), ("thought".into(), "reply".into()));
    assert_eq!(live.take_unfinished(), (String::new(), String::new()));
}

#[test]
fn only_accepted_round_end_and_waiting_clear_both_channels() {
    for event in [
        ce::MODEL_CALL_STARTED,
        ce::MODEL_CALL_COMPLETED,
        ce::USER_MESSAGE,
        ce::WAKE,
        ce::INTERRUPTED,
    ] {
        let mut live = populated();
        live.round_event(event);
        assert_eq!(live.reply(), "reply", "{event}");
        assert_eq!(live.thinking(), "thought", "{event}");
    }
    for event in [
        ce::TURN_COMPLETED,
        lattice::components::minimal_loop::WAITING,
    ] {
        let mut live = populated();
        live.round_event(event);
        assert!(live.reply().is_empty(), "{event}");
        assert!(live.thinking().is_empty(), "{event}");
    }
}

#[test]
fn only_thinking_that_was_recorded_leaves_the_text() {
    for (text, recorded, expected) in [
        ("<think>why</think>\nHalf", "why", "Half"),
        (
            "<thinking>one</thinking>Half<thinking>two</thinking> of",
            "one\ntwo",
            "Half of",
        ),
        ("<think>why</think>", "why", ""),
        // Not finished, written about, or not recorded.
        ("<think>why", "", "<think>why"),
        (
            "Write <think>x</think> to think",
            "an example",
            "Write <think>x</think> to think",
        ),
        ("<think>why</think>Half", "", "<think>why</think>Half"),
        ("Half", "why", "Half"),
    ] {
        let mut live = LiveOutput::default();
        live.seed_reply(text.into());
        live.drop_recorded_thinking(recorded);
        assert_eq!(live.reply(), expected, "{text}");
    }
}
