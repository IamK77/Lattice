use super::*;
use ratatui::{backend::TestBackend, Terminal};
use serde_json::{json, Value};

#[path = "interruption_tests/indexed.rs"]
mod indexed;
#[path = "interruption_tests/races.rs"]
mod races;

fn event(seq: u64, kind: &str, cause: Option<u64>, payload: Value) -> EventEnvelope {
    EventEnvelope {
        v: 1,
        id: format!("e{seq}"),
        seq,
        stream: "test".into(),
        time: "t".into(),
        event_type: kind.into(),
        source: "test".into(),
        causes: cause.into_iter().map(|seq| format!("e{seq}")).collect(),
        origin: None,
        reason: None,
        payload,
    }
}

fn interrupted(by: &str) -> Vec<EventEnvelope> {
    vec![
        event(
            1,
            core_events::USER_MESSAGE,
            None,
            json!({"text":"question"}),
        ),
        event(
            2,
            core_events::MODEL_CALL_STARTED,
            Some(1),
            json!({"model":"fixture","input":{"parts":[],"fingerprint":"fixture"}}),
        ),
        event(3, core_events::INTERRUPTED, Some(2), json!({"by":by})),
        event(
            4,
            core_events::OUTPUT_REPLY,
            Some(3),
            json!({"cancelled":true}),
        ),
        event(5, core_events::TURN_COMPLETED, Some(3), json!({})),
    ]
}

fn frame(ui: &mut Ui) -> String {
    let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
    super::draw_ui(&mut terminal, ui).unwrap();
    let buffer = terminal.backend().buffer();
    (0..20)
        .map(|y| (0..80).map(|x| buffer[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn interruption_status_uses_the_footer_without_a_synthetic_reply() {
    for (reason, expected) in [
        ("deadline", "Timed out"),
        ("cancelled", "Interrupted"),
        ("future-reason", "Interrupted"),
    ] {
        let mut ui = Ui::replayed(&interrupted(reason));
        let screen = frame(&mut ui);
        assert!(screen.contains(expected), "{reason}: {screen}");
        assert!(!screen.contains("Done"), "{reason}: {screen}");
        assert!(!screen.contains("[interrupted]"), "{reason}: {screen}");
        assert!(
            !ui.entries
                .iter()
                .any(|entry| matches!(entry, Entry::Agent(_))),
            "no text means no invented answer card"
        );
    }
}

/// A turn whose model call came back with an error, as the loop records it.
fn failed() -> Vec<EventEnvelope> {
    let error = json!({"code":"provider.http","message":"API error 401: no such key",
        "blame":"environment","retryable":false,"transient":false});
    let mut events = interrupted("user");
    events[2] = event(
        3,
        core_events::MODEL_CALL_COMPLETED,
        Some(2),
        json!({"status":"error","error":error}),
    );
    events[3].payload = json!({"text":null,"cancelled":false,"error":error});
    events
}

#[test]
fn a_turn_whose_model_call_failed_does_not_end_with_done() {
    use ratatui::style::Color;
    let color_of = |ui: &mut Ui, word: &str| -> Option<Color> {
        let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        super::draw_ui(&mut terminal, ui).unwrap();
        let buffer = terminal.backend().buffer();
        (0..20).find_map(|y| {
            let row: String = (0..80).map(|x| buffer[(x, y)].symbol()).collect();
            // The words before it are one cell each.
            let at = row.find(word).map(|at| row[..at].chars().count() as u16)?;
            Some(buffer[(at, y)].fg)
        })
    };
    let mut ui = Ui::replayed(&failed());
    // However long ago it was: the animation that types Done never runs.
    for tick in [0, 10, 40, 400] {
        ui.tick = tick;
        let screen = frame(&mut ui);
        assert!(screen.contains("· Failed"), "tick {tick}: {screen}");
        assert!(!screen.contains("Done"), "tick {tick}: {screen}");
        assert!(screen.contains("no such key"), "the reason stays: {screen}");
    }
    assert_eq!(color_of(&mut ui, "Failed"), Some(theme::ERR));
    let mut stopped = Ui::replayed(&interrupted("user"));
    assert_eq!(color_of(&mut stopped, "Interrupted"), Some(theme::RULE));

    // The next turn is judged by itself.
    let mut events = failed();
    for (at, mut next) in interrupted("user").into_iter().enumerate() {
        next.id = format!("e{}", at + 6);
        next.seq = at as u64 + 6;
        next.causes = match at {
            0 => vec![],
            4 => vec!["e8".into()],
            at => vec![format!("e{}", at + 5)],
        };
        if at == 2 {
            next.event_type = core_events::MODEL_CALL_COMPLETED.into();
            next.payload = json!({"status":"ok","text":"Fine now"});
        }
        if at == 3 {
            next.payload = json!({"text":"Fine now","cancelled":false,"error":null});
        }
        events.push(next);
    }
    assert_eq!(Ui::replayed(&events).turn_status(), "Done");
    assert_eq!(Ui::replayed(&events[..5]).turn_status(), "Failed");
}

/// Who writes the text down: some adapters record what came before the error,
/// others only the error.
#[test]
fn an_answer_that_breaks_off_keeps_its_text_above_the_error() {
    let cards = |ui: &Ui| -> Vec<String> {
        let shown = ui.entries.iter().map(|entry| match entry {
            Entry::Thinking(card) => format!("thought {}", card.lines.join("|")),
            Entry::Agent(text) => format!("said {text}"),
            Entry::Error(text) => format!("error {text}"),
            Entry::User(text) => format!("asked {text}"),
            _ => "other".to_string(),
        });
        shown.collect()
    };
    let whole = [
        "asked question",
        "thought because",
        "said Half an ans",
        "error API error 401: no such key",
    ];
    for recorded in [false, true] {
        let mut events = failed();
        if recorded {
            let thought = json!([{"kind":"text","text":"because"}]);
            events[2].payload["reasoning"] = thought;
            events[2].payload["text"] = json!("Half an ans");
            events[3].payload["text"] = json!("Half an ans");
        }
        let mut ui = Ui::replayed(&events[..2]);
        ui.live_output.seed_thinking("because".into());
        ui.live_output.seed_reply("Half an ans".into());
        for event in &events[2..] {
            ui.absorb(event, event.seq as usize);
        }
        assert_eq!(cards(&ui), whole, "recorded: {recorded}");
        assert_eq!(ui.turn_status(), "Failed");
        assert!(ui.streaming().is_empty() && ui.thinking().is_empty());
        // Opened again it shows what is on record, and always the reason.
        let again = cards(&Ui::replayed(&events));
        let expected = if recorded {
            &whole[..]
        } else {
            &[whole[0], whole[3]]
        };
        assert_eq!(again, expected, "recorded: {recorded}");
    }
    // Nothing had come yet: there is no empty answer.
    let mut events = failed();
    events[2].payload["text"] = json!("");
    events[3].payload["text"] = json!("");
    assert_eq!(cards(&Ui::replayed(&events)), [whole[0], whole[3]]);
}

#[test]
fn interruption_status_preserves_actual_live_text() {
    let events = interrupted("deadline");
    let mut ui = Ui::replayed(&[]);
    for event in &events[..2] {
        ui.absorb(event, event.seq as usize);
    }
    ui.live_output.seed_reply("Actual partial answer".into());
    for event in &events[2..] {
        ui.absorb(event, event.seq as usize);
    }
    let screen = frame(&mut ui);
    assert!(screen.contains("Actual partial answer"), "{screen}");
    assert!(screen.contains("Timed out"), "{screen}");
    assert!(!screen.contains("[interrupted]"), "{screen}");
    ui.domain.turns.quiescent(100);
    assert_eq!(ui.turn_status(), "Timed out");
    assert_eq!(
        ui.entries
            .iter()
            .filter(|entry| matches!(entry, Entry::Agent(text) if text == "Actual partial answer"))
            .count(),
        1
    );
}

#[test]
fn interruption_status_keeps_committed_cancelled_text_once_and_literal_text_intact() {
    for text in ["Actual answer", "[interrupted]", ""] {
        let mut events = interrupted("user");
        events[2] = event(
            3,
            core_events::MODEL_CALL_COMPLETED,
            Some(2),
            json!({"status":"cancelled","text":text}),
        );
        events[3].payload = json!({"cancelled":true,"text":text});
        let mut ui = Ui::replayed(&events[..2]);
        if !text.is_empty() {
            ui.live_output.seed_reply(text.into());
        }
        for event in &events[2..] {
            ui.absorb(event, event.seq as usize);
        }
        assert_eq!(ui.turn_status(), "Interrupted");
        let answers: Vec<_> = ui
            .entries
            .iter()
            .filter_map(|entry| {
                if let Entry::Agent(text) = entry {
                    Some(text.as_str())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(answers, if text.is_empty() { vec![] } else { vec![text] });
    }
}

#[test]
fn interruption_status_ignores_tool_and_auxiliary_interruptions() {
    let mut ui = Ui::replayed(&interrupted("deadline")[..2]);
    ui.absorb(
        &event(
            3,
            core_events::TOOL_EXEC_STARTED,
            Some(2),
            json!({"call":"tool","tool":"Read"}),
        ),
        3,
    );
    ui.live_output.seed_reply("Current answer".into());
    ui.absorb(
        &event(
            4,
            core_events::INTERRUPTED,
            Some(3),
            json!({"by":"deadline"}),
        ),
        4,
    );
    ui.absorb(
        &event(
            5,
            core_events::MODEL_CALL_STARTED,
            Some(2),
            json!({"purpose":"condense"}),
        ),
        5,
    );
    ui.absorb(
        &event(
            6,
            core_events::INTERRUPTED,
            Some(5),
            json!({"by":"deadline"}),
        ),
        6,
    );
    assert!(ui.busy());
    assert_eq!(ui.streaming(), "Current answer");
    ui.absorb(
        &event(
            7,
            core_events::MODEL_CALL_COMPLETED,
            Some(2),
            json!({"status":"ok","text":"Final answer"}),
        ),
        7,
    );
    ui.absorb(
        &event(
            8,
            core_events::OUTPUT_REPLY,
            Some(7),
            json!({"text":"Final answer"}),
        ),
        8,
    );
    ui.absorb(
        &event(9, core_events::TURN_COMPLETED, Some(7), json!({})),
        9,
    );
    assert!(!ui.busy());
    assert_eq!(ui.turn_status(), "Done");
    assert!(frame(&mut ui).contains("Done"));
}

/// The adapter was told to stop and said how far it got. That is the ending,
/// and why it had to stop is on the ledger before it.
#[test]
fn a_model_call_that_answers_after_its_deadline_is_timed_out() {
    let model = "test";
    for (cause, components, status, expected) in [
        (2, &[model] as &[_], "cancelled", "Timed out"),
        (2, &["observer", model], "cancelled", "Timed out"),
        (2, &[model, "observer"], "cancelled", "Timed out"),
        // It was done by then.
        (2, &[model], "ok", "Done"),
        // What went wrong says more than that it was late.
        (2, &[model], "error", "Failed"),
        // Somebody else was slow, or with another call.
        (2, &["observer"], "cancelled", "Interrupted"),
        (1, &[model], "cancelled", "Interrupted"),
    ] {
        let mut events = interrupted("unused")[..2].to_vec();
        for component in components {
            let late = json!({"component":component,"timeoutMs":1});
            events.push(event(3, core_events::DEADLINE_EXCEEDED, Some(cause), late));
        }
        let answer = json!({"status":status,"text":"half of it"});
        events.push(event(4, core_events::MODEL_CALL_COMPLETED, Some(2), answer));
        let reply = json!({"text":"half of it","cancelled":status == "cancelled"});
        events.push(event(5, core_events::OUTPUT_REPLY, Some(4), reply));
        events.push(event(6, core_events::TURN_COMPLETED, Some(4), json!({})));
        let mut ui = Ui::replayed(&events);
        let screen = frame(&mut ui);
        assert_eq!(ui.turn_status(), expected);
        assert!(screen.contains(expected), "{screen}");
        assert!(screen.contains("half of it"), "{screen}");
    }
}

#[test]
fn interruption_status_rejects_old_endings_and_quiet_after_new_activity() {
    let mut ui = Ui::replayed(&interrupted("deadline"));
    ui.domain.turns.submitted_input();
    ui.domain.turns.quiescent(20);
    assert!(ui.busy());
    ui.absorb(
        &event(6, core_events::USER_MESSAGE, None, json!({"text":"next"})),
        21,
    );
    ui.absorb(
        &event(7, core_events::MODEL_CALL_STARTED, Some(6), json!({})),
        22,
    );
    ui.live_output.seed_reply("New answer".into());
    ui.live_output.seed_thinking("New thought".into());
    for old in [
        event(
            8,
            core_events::INTERRUPTED,
            Some(2),
            json!({"by":"deadline"}),
        ),
        event(
            9,
            core_events::MODEL_CALL_COMPLETED,
            Some(2),
            json!({"status":"cancelled","reasoning":[{"kind":"text","text":"Old thought"}]}),
        ),
        event(10, core_events::TURN_COMPLETED, Some(3), json!({})),
    ] {
        ui.absorb(&old, old.seq as usize);
    }
    ui.domain.turns.quiescent(30);
    assert!(ui.busy());
    assert!(ui.done_at().is_none());
    assert_eq!(ui.streaming(), "New answer");
    assert_eq!(ui.thinking(), "New thought");
}

#[test]
fn interruption_status_follows_forwarded_calls_and_keeps_first_outcome() {
    let mut ui = Ui::replayed(&interrupted("deadline")[..2]);
    ui.absorb(
        &event(3, core_events::MODEL_CALL_STARTED, Some(2), json!({})),
        3,
    );
    ui.live_output.seed_reply("Partial".into());
    for next in [
        event(
            4,
            core_events::INTERRUPTED,
            Some(2),
            json!({"by":"deadline"}),
        ),
        event(
            5,
            core_events::OUTPUT_REPLY,
            Some(4),
            json!({"cancelled":true}),
        ),
        event(6, core_events::TURN_COMPLETED, Some(4), json!({})),
        event(
            7,
            core_events::MODEL_CALL_COMPLETED,
            Some(3),
            json!({"status":"cancelled"}),
        ),
        event(8, core_events::TURN_COMPLETED, Some(7), json!({})),
    ] {
        ui.absorb(&next, next.seq as usize);
    }
    assert_eq!(ui.turn_status(), "Timed out");
    assert_eq!(
        ui.entries
            .iter()
            .filter(|entry| matches!(entry, Entry::Agent(text) if text == "Partial"))
            .count(),
        1
    );
}
