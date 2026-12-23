use super::*;
use lattice::components::{context_gate, minimal_loop, silent_ui};
use lattice::{core_events as ce, EventDraft, EventLog};

#[test]
fn compact_command_is_control_input_not_a_chat_turn_or_model_change() {
    let (sent, received) = std::sync::mpsc::channel();
    let session = Session::spawn("ui", move |_| {
        let manifest = silent_ui::manifest();
        let registry = [(silent_ui::NAME.into(), manifest)].into();
        let mut factories: std::collections::HashMap<String, lattice::Factory> = [(
            silent_ui::NAME.into(),
            Box::new(|_: Option<&Value>| -> Box<dyn lattice::Component> {
                Box::new(silent_ui::SilentUi::new(Default::default()))
            }) as lattice::Factory,
        )]
        .into();
        let assembly = lattice::AssemblyManifest {
            instances: [(
                "ui".into(),
                lattice::ComponentInstance {
                    component: silent_ui::NAME.into(),
                    requires: vec![],
                    config: None,
                },
            )]
            .into(),
            wires: vec![],
        };
        let mut kernel =
            lattice::Kernel::start(&assembly, &registry, &mut factories, Default::default())?;
        kernel.subscribe_log(move |event| {
            let _ = sent.send(event.clone());
        });
        Ok(kernel)
    })
    .unwrap();
    let reader = session.log_reader();
    let mut ui = Ui::replayed(&[]);
    assert!(slash_catalog::SLASH
        .iter()
        .any(|command| command.name == "/compact"));
    assert!(!run_slash(&mut ui, "/compact", None));
    assert_eq!(ui.flash.as_deref(), Some("no session to compact"));
    assert!(!run_slash(&mut ui, "/compact extra", Some(&session)));
    assert_eq!(ui.flash.as_deref(), Some("usage: /compact (no arguments)"));
    ui.flash = None;
    assert!(!run_slash(&mut ui, "/compact", Some(&session)));
    assert_eq!(ui.flash, None, "the activity line answers it");
    assert!(!ui.busy());
    assert_eq!(ui.entry_count(), 0);
    let event = received
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    session.shutdown();
    assert_eq!(event.event_type, ce::EXTERNAL_INPUT);
    assert_eq!(
        event.payload,
        json!({"channel":context_gate::COMPACT_CHANNEL})
    );
    assert!(event.causes.is_empty());
    let mut controls = Vec::new();
    reader
        .visit_range(1, reader.snapshot_end(), |events| {
            for event in events {
                assert!(!matches!(
                    event.event_type.as_str(),
                    ce::USER_MESSAGE | ce::MODEL_CALL_STARTED
                ));
                if event.event_type == ce::EXTERNAL_INPUT {
                    controls.push(event.clone());
                }
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(controls.len(), 1, "only the valid command is emitted");
    assert_eq!(controls[0].id, event.id);
}

fn append(
    log: &mut EventLog,
    kind: &str,
    causes: &[&str],
    payload: Value,
) -> lattice::EventEnvelope {
    log.append(
        EventDraft::new(kind, causes, payload).with_reason("compaction fixture"),
        "fixture",
    )
    .unwrap()
}

fn request(log: &mut EventLog) -> lattice::EventEnvelope {
    append(
        log,
        ce::MODEL_CALL_STARTED,
        &[],
        json!({
            "model":"fixture", "input":{"parts":[],"fingerprint":"sha256:fixture"},
            "purpose":context_gate::CONDENSE_PURPOSE,
        }),
    )
}

#[test]
fn compaction_pause_survives_terminal_checkpoints_and_updates_at_the_delivered_prefix() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("compaction.ledger");
    let mut declarations = ce::core_event_decls();
    declarations.extend(context_gate::manifest().events);
    let mut log = EventLog::open_segmented(declarations, "fixture", root, 4096).unwrap();
    let call = request(&mut log);
    let failed = append(
        &mut log,
        ce::MODEL_CALL_COMPLETED,
        &[&call.id],
        json!({
            "status":"error", "purpose":context_gate::CONDENSE_PURPOSE,
            "error":{"code":"stream_read_error", "message":"fixture failure", "blame":"provider"},
        }),
    );
    let reader = log.reader();
    let mut ui = Ui::replayed(&[]);
    ui.replay_prefix(&reader, failed.seq).unwrap();
    let expected = ui.compaction_status().unwrap().clone();
    assert_eq!(expected.failure.as_ref().unwrap().event, failed.id);
    assert!(!expected.in_flight);
    let mut warm = Ui::replayed(&[]);
    warm.replay_prefix(&reader, failed.seq).unwrap();
    assert_eq!(warm.recovery.as_ref().unwrap().replayed, 0);
    assert_eq!(warm.compaction_status(), Some(&expected));

    let retry = request(&mut log);
    let cancelled = append(
        &mut log,
        ce::MODEL_CALL_COMPLETED,
        &[&retry.id],
        json!({
            "status":"cancelled", "purpose":context_gate::CONDENSE_PURPOSE,
        }),
    );
    let changed = append(
        &mut log,
        ce::EXTERNAL_INPUT,
        &[],
        json!({"channel":context_gate::MODEL_CHANNEL}),
    );
    // Later records already exist, but the terminal may not display their
    // effects ahead of the event currently being absorbed.
    warm.try_absorb_profiled(&retry, 0, None).unwrap();
    let status = warm.compaction_status().unwrap();
    assert!(status.in_flight);
    assert_eq!(status.failure, expected.failure);
    warm.try_absorb_profiled(&cancelled, 0, None).unwrap();
    assert_eq!(warm.compaction_status(), Some(&expected));
    warm.try_absorb_profiled(&changed, 0, None).unwrap();
    assert!(warm.compaction_status().is_none());
}

#[test]
fn skipped_compaction_has_a_local_notice_without_changing_the_conversation() {
    let mut declarations = ce::core_event_decls();
    declarations.extend(context_gate::manifest().events);
    let mut log = EventLog::in_memory(declarations, "fixture");
    let skipped = log
        .append(
            EventDraft::new(
                context_gate::DECISION,
                &[],
                json!({
                    "scale":"manual", "action":"compact_skipped",
                }),
            )
            .with_reason("Already compacting"),
            "fixture",
        )
        .unwrap();
    let mut ui = Ui::replayed(&[]);
    ui.absorb(&skipped, 0);
    assert_eq!(ui.flash.as_deref(), Some("Already compacting"));
    assert_eq!(ui.entry_count(), 0);
    assert!(!ui.busy());
}

const REASON: &str = "response protection is unavailable";
/// What an HTTP endpoint's refusal looks like on the ledger.
const REFUSAL: &str = r#"API error 400: {"error": {"message": "response protection is unavailable", "type": "server_error"}}"#;
const PAUSED: &str = "auto-compact paused · /compact";

/// A conversation folded live from its ledger: what the loop, the gate and the
/// compactor record, one event at a time.
struct Talk {
    log: EventLog,
    ui: Ui,
}

impl Talk {
    /// Seven answers in, with 144,281 of 268,000 tokens used.
    fn new(model: &str) -> Self {
        let mut types = ce::core_event_decls();
        types.extend(context_gate::manifest().events);
        types.extend(minimal_loop::manifest().events);
        let mut log = EventLog::in_memory(types, "talk");
        let opened = json!({"lattice":"0","started":"now","instances":{}});
        append(&mut log, ce::STREAM_OPENED, &[], opened);
        let mut ui = Ui::replayed(&[]);
        ui.replay_prefix(&log.reader(), 1).unwrap();
        *ui.domain.model.fixture_catalog() = view::ModelView {
            rows: vec![view::ModelRow {
                id: model.into(),
                model: model.into(),
                window: Some(268_000),
                key_present: true,
                ..Default::default()
            }],
            now: Some(0),
        };
        ui.workspace = "/work/demo".into();
        let mut talk = Self { log, ui };
        for _ in 0..7 {
            let ask = talk.ask();
            talk.answer(&ask, 144_281);
        }
        talk
    }

    fn add(&mut self, kind: &str, causes: &[&str], payload: Value, reason: &str) -> String {
        let draft = EventDraft::new(kind, causes, payload).with_reason(reason);
        let mut event = self.log.append(draft, "fixture").unwrap();
        event.time = "2026-12-22T08:00:00.000Z".into();
        let id = event.id.clone();
        fold_render(&mut self.ui, RenderEvent::Appended(Box::new(event))).unwrap();
        id
    }

    /// Someone says something and the loop asks the model about it.
    fn ask(&mut self) -> String {
        let said = self.add(ce::USER_MESSAGE, &[], json!({"text":"question"}), "said");
        let request = json!({"model":"fixture", "system":"s".repeat(2_000),
            "input":{"fingerprint":"sha256:fixture","parts":[{"event":said}]}});
        self.add(ce::MODEL_CALL_STARTED, &[&said], request, "ask")
    }

    /// The gate lets a request through and the model answers it.
    fn answer(&mut self, ask: &str, used: u64) {
        let request = json!({"model":"fixture", "system":"s".repeat(2_000),
            "input":{"fingerprint":"sha256:fixture","parts":[]}});
        let call = self.add(ce::MODEL_CALL_STARTED, &[ask], request, "forward");
        let done = json!({"status":"ok", "text":"Here is the answer.",
            "usage":{"prompt_tokens":used,"completion_tokens":40}});
        let done = self.add(ce::MODEL_CALL_COMPLETED, &[&call], done, "answered");
        self.end_turn(&done);
    }

    fn end_turn(&mut self, outcome: &str) {
        self.add(ce::TURN_COMPLETED, &[outcome], json!({}), "ended");
    }

    /// A compaction for a held request, or for `/compact` itself.
    fn compact(&mut self, held: Option<&str>) -> String {
        let origin = match held {
            Some(ask) => ask.to_string(),
            None => {
                let command = json!({"channel":context_gate::COMPACT_CHANNEL});
                self.add(ce::EXTERNAL_INPUT, &[], command, "asked for")
            }
        };
        let scale = if held.is_some() { "window" } else { "manual" };
        let decision = json!({"action":"condense","scale":scale});
        let decided = self.add(context_gate::DECISION, &[&origin], decision, "compacting");
        let request = json!({"model":"condenser", "purpose":context_gate::CONDENSE_PURPOSE,
            "input":{"parts":[],"fingerprint":"sha256:fixture"}});
        self.add(ce::MODEL_CALL_STARTED, &[&decided], request, "summarize")
    }

    fn end_compaction(&mut self, call: &str, action: &str, outcome: Value, reason: &str) {
        let done = self.add(ce::MODEL_CALL_COMPLETED, &[call], outcome, "settled");
        let decision = json!({"action":action,"scale":"window"});
        self.add(context_gate::DECISION, &[&done], decision, reason);
    }

    fn fail(&mut self, call: &str, message: &str) {
        let error = json!({"code":"provider.bad_request","message":message,"blame":"request"});
        let outcome = json!({"status":"error","error":error});
        self.end_compaction(call, "suspend", outcome, "Background compaction failed");
    }

    fn adopt(&mut self, call: &str) {
        let done = json!({"status":"ok","text":"Done: Open: State: Facts:"});
        let done = self.add(ce::MODEL_CALL_COMPLETED, &[call], done, "summarized");
        let summary = json!({"covers":[],"text":"Done: Open: State: Facts:"});
        self.add(context_gate::SUMMARY, &[&done], summary, "adopted");
    }

    /// The gate ends a request it held back, and the loop ends the turn.
    fn refuse(&mut self, ask: &str, cause: Option<&str>) {
        let mut payload = json!({"by":"context","component":"ctx"});
        if let Some(cause) = cause {
            payload["cause"] = json!(cause);
        }
        let ended = self.add(ce::INTERRUPTED, &[ask], payload, "Not sent. Original kept");
        self.end_turn(&ended);
    }

    /// The screen once any "Done" has finished typing itself.
    fn frame(&mut self, width: u16, height: u16) -> FrameSnapshot {
        self.ui.tick += SETTLED_TICK;
        snapshot(&self.ui, width, height)
    }

    /// The activity line without its breathing glyph.
    fn activity(&mut self) -> String {
        let frame = self.frame(60, 24);
        let row = &frame.rows[frame.transcript.bottom() as usize + 1];
        row.trim_end().chars().skip(3).collect()
    }

    fn bar(&mut self, width: u16) -> String {
        self.frame(width, 24)
            .rows
            .last()
            .unwrap()
            .trim()
            .to_string()
    }

    /// What the receipt above the input says, taken as a key press takes it.
    fn receipt(&mut self) -> Option<String> {
        let said = self.ui.flash.clone();
        if let Some(said) = &said {
            let frame = self.frame(60, 24);
            assert!(frame.rows.contains(&format!("{:<60}", format!("  {said}"))));
        }
        self.ui.flash = None;
        said
    }

    fn press(&mut self, session: &Session, code: KeyCode) {
        let key = ratatui::crossterm::event::KeyEvent::from(code);
        let hit = drawn(&self.ui, 60, 24);
        assert!(!on_key(&mut self.ui, Some(session), key, &hit));
    }
}

/// A session with nothing in it but the frontend: it records what is sent.
fn listener() -> Session {
    Session::spawn("ui", |_| {
        let registry = [(silent_ui::NAME.into(), silent_ui::manifest())];
        let assembly = lattice::AssemblyManifest {
            instances: [(
                "ui".into(),
                lattice::ComponentInstance::new(silent_ui::NAME, None),
            )]
            .into(),
            wires: vec![],
        };
        let mut factories: std::collections::HashMap<String, lattice::Factory> = [(
            silent_ui::NAME.into(),
            Box::new(|_: Option<&Value>| -> Box<dyn lattice::Component> {
                Box::new(silent_ui::SilentUi::new(Default::default()))
            }) as lattice::Factory,
        )]
        .into();
        lattice::Kernel::start(
            &assembly,
            &registry.into(),
            &mut factories,
            Default::default(),
        )
    })
    .unwrap()
}

/// What the person's side sent, once the session is closed.
fn sent(session: Session) -> Vec<lattice::EventEnvelope> {
    let log = session.finish_shutdown().unwrap().log;
    let events = log.replay(1).unwrap().into_iter();
    events
        .filter(|event| {
            matches!(
                event.event_type.as_str(),
                ce::EXTERNAL_INPUT | ce::USER_MESSAGE | ce::MODEL_CALL_STARTED
            ) || event.payload["by"] == "user"
        })
        .collect()
}

#[test]
fn a_pause_is_explained_above_the_picture_at_every_size() {
    let mut talk = Talk::new("claude-sonnet-5");
    let call = talk.compact(None);
    talk.fail(&call, REFUSAL);
    talk.ui.flash = None;
    talk.ui.panel.show(AT_CONTEXT);
    for (width, height) in [(60, 24), (100, 30)] {
        let frame = talk.frame(width, height);
        let rows: Vec<_> = frame.rows.iter().map(|row| row.trim_end()).collect();
        assert_eq!(
            rows[3..8],
            [
                "  54% full · 144,281 of 268,000",
                "",
                "  Auto-compact paused: response protection is unavailable",
                "  Messages stop when nearly full · /compact tries again",
                "",
            ],
            "{rows:#?}"
        );
        assert!(rows[8].starts_with("   ███"), "then the picture: {rows:#?}");
        let screen = rows.join("\n");
        for once in ["54%", "144,281 of", REASON, "/compact"] {
            assert_eq!(screen.matches(once).count(), 1, "{once}: {screen}");
        }
    }
}

#[test]
fn a_retry_and_the_pause_it_may_end_are_both_shown_and_looking_sends_nothing() {
    let mut talk = Talk::new("claude-sonnet-5");
    let call = talk.compact(None);
    talk.fail(&call, REFUSAL);
    let retry = talk.compact(None);
    let session = listener();
    for c in "/context".chars() {
        talk.press(&session, KeyCode::Char(c));
    }
    talk.press(&session, KeyCode::Enter);
    let screen = talk.frame(60, 24).rows.join("\n");
    assert!(screen.contains("Auto-compact paused: response protection is unavailable"));
    assert!(
        screen.contains("Messages stop when nearly full  "),
        "{screen}"
    );
    assert_eq!(talk.activity(), "Compacting");
    talk.press(&session, KeyCode::Esc);
    assert!(talk.ui.panel.active().is_none());
    assert!(talk.bar(60).ends_with(PAUSED));
    assert_eq!(talk.activity(), "Compacting");
    let sent = sent(session);
    assert!(sent.is_empty(), "{sent:#?}");

    // The attempt's own failure replaces the reason; success ends the pause.
    talk.fail(&retry, "the second reason");
    talk.ui.panel.show(AT_CONTEXT);
    let screen = talk.frame(60, 24).rows.join("\n");
    assert!(screen.contains("Auto-compact paused: the second reason"));
    assert!(!screen.contains(REASON));
    let last = talk.compact(None);
    talk.adopt(&last);
    let screen = talk.frame(60, 24).rows.join("\n");
    assert!(!screen.contains("Auto-compact"), "{screen}");
    assert!(!screen.contains("Messages stop"), "{screen}");
}

#[test]
fn a_running_compaction_takes_the_activity_line_and_not_the_status_bar() {
    let mut talk = Talk::new("claude-sonnet-5");
    assert!(talk.activity().starts_with("Done ("));
    let idle = "claude-sonnet-5 · ctx 54% · demo";
    assert!(talk.bar(60).ends_with(idle));

    // For a request that waits for it: the turn is running, and so is its clock.
    let ask = talk.ask();
    let call = talk.compact(Some(&ask));
    assert!(talk.activity().starts_with("Compacting ("));
    assert!(talk.bar(60).starts_with("Esc interrupt "));
    assert!(talk.bar(60).ends_with(idle));
    talk.adopt(&call);
    let resumed = talk.activity();
    assert!(!resumed.contains("Compacting") && !resumed.contains("Done"));
    talk.answer(&ask, 144_281);
    assert!(talk.activity().starts_with("Done ("));

    // By hand, with no turn: the last turn's totals are not this work's.
    let call = talk.compact(None);
    assert!(!talk.ui.busy());
    assert_eq!(talk.activity(), "Compacting");
    assert!(animating(&talk.ui), "the line has to keep moving");
    let mut letters = |tick| {
        talk.ui.tick = tick;
        activity::line(&talk.ui, 60).spans.len()
    };
    assert!((0..200).any(|tick| letters(tick) > 2), "and it does");
    assert!(talk.bar(60).starts_with("Esc interrupt "));
    assert!(talk.bar(60).ends_with(idle));
    talk.adopt(&call);
    assert!(talk.activity().starts_with("Done ("));
    assert!(!animating(&talk.ui));

    // Nothing arrives any more once the ledger failed, so nothing is running.
    talk.compact(None);
    let failed = RenderEvent::LedgerFailed("disk full".into());
    fold_render(&mut talk.ui, failed).unwrap();
    assert!(!talk.ui.compacting());
}

#[test]
fn a_message_held_back_by_compaction_is_stopped_and_not_interrupted() {
    for (cause, expected) in [
        (Some("failed"), "Stopped ("),
        (Some("too_few"), "Stopped ("),
        (Some("ended"), "Stopped ("),
        // The person stopped it, changed the model, or the ledger is older.
        (None, "Interrupted ("),
    ] {
        let mut talk = Talk::new("claude-sonnet-5");
        let ask = talk.ask();
        talk.refuse(&ask, cause);
        assert!(!talk.ui.busy());
        let line = talk.activity();
        assert!(line.starts_with(expected), "{cause:?}: {line}");
        let mut reopened = Ui::replayed(&[]);
        let reader = talk.log.reader();
        reopened
            .replay_prefix(&reader, reader.snapshot_end())
            .unwrap();
        assert_eq!(reopened.turn_status(), talk.ui.turn_status());
        // The next answer is an ordinary one again.
        let ask = talk.ask();
        talk.answer(&ask, 144_281);
        assert!(talk.activity().starts_with("Done ("));
    }
}

#[test]
fn every_end_of_a_compaction_is_said_once() {
    let mut talk = Talk::new("claude-sonnet-5");
    let failed = format!("Compaction failed: {REASON}");

    // By hand: it fails, is refused, is cancelled, and works.
    let call = talk.compact(None);
    assert_eq!(talk.receipt(), None, "the activity line says it is running");
    talk.fail(&call, REFUSAL);
    assert_eq!(talk.receipt().as_ref(), Some(&failed));
    let call = talk.compact(None);
    let answer = json!({"status":"ok","text":"no summary"});
    talk.end_compaction(&call, "suspend", answer, "the summary was not usable");
    let unusable = "Compaction failed: the summary was not usable";
    assert_eq!(talk.receipt().as_deref(), Some(unusable));
    let call = talk.compact(None);
    let cancelled = json!({"status":"cancelled"});
    talk.end_compaction(&call, "compact_skipped", cancelled, "Compaction cancelled");
    assert_eq!(talk.receipt().as_deref(), Some("Compaction cancelled"));
    let call = talk.compact(None);
    talk.adopt(&call);
    let compacted = "Compacted. Send a message to continue.";
    assert_eq!(talk.receipt().as_deref(), Some(compacted));

    // A turn that waited for the summary goes on; there is nothing to do.
    let ask = talk.ask();
    let call = talk.compact(Some(&ask));
    talk.adopt(&call);
    assert_eq!(talk.receipt(), None);
    talk.answer(&ask, 144_281);

    // Held back: why, then and for every message until it works.
    let ask = talk.ask();
    let call = talk.compact(Some(&ask));
    talk.fail(&call, REFUSAL);
    talk.refuse(&ask, Some("failed"));
    assert_eq!(talk.receipt().as_ref(), Some(&failed));
    let ask = talk.ask();
    talk.refuse(&ask, Some("failed"));
    assert_eq!(talk.receipt().as_ref(), Some(&failed));
    // An old failure is not the reason another attempt came to nothing.
    let ask = talk.ask();
    talk.refuse(&ask, Some("ended"));
    let ended = "Compaction ended without a summary";
    assert_eq!(talk.receipt().as_deref(), Some(ended));
    let ask = talk.ask();
    talk.refuse(&ask, Some("too_few"));
    let too_few = "Too few older messages to compact";
    assert_eq!(talk.receipt().as_deref(), Some(too_few));
    // An older ledger does not say, and neither does the screen.
    let ask = talk.ask();
    talk.refuse(&ask, None);
    assert_eq!(talk.receipt(), None);
}

#[test]
fn a_narrow_status_bar_keeps_the_pause_and_drops_the_rest() {
    let mut talk = Talk::new("a-model-with-quite-a-long-name");
    let call = talk.compact(None);
    talk.fail(&call, REFUSAL);
    assert_eq!(talk.bar(60).matches(PAUSED).count(), 1);
    assert!(!talk.bar(60).contains("a-model"));
    let ask = talk.ask();
    assert!(talk.bar(60).starts_with("Esc interrupt "));
    assert!(talk.bar(60).ends_with(PAUSED));
    talk.answer(&ask, 144_281);
    let all = format!("{PAUSED} · a-model-with-quite-a-long-name · ctx 54% · demo");
    assert!(talk.bar(100).ends_with(&all), "{}", talk.bar(100));
}

#[test]
fn escape_stops_a_compaction_that_no_turn_waits_for_and_keeps_the_draft() {
    let mut talk = Talk::new("claude-sonnet-5");
    talk.ui.draft.edit().set("half a thought");
    talk.ui.draft.edit().word_left();
    let session = listener();
    talk.press(&session, KeyCode::Esc);
    assert!(sent(session).is_empty(), "nothing runs yet");

    talk.compact(None);
    let session = listener();
    talk.press(&session, KeyCode::Esc);
    let sent = sent(session);
    assert_eq!(sent.len(), 1, "{sent:#?}");
    assert_eq!(sent[0].event_type, ce::INTERRUPTED);
    assert_eq!(sent[0].payload, json!({"by":"user"}));
    assert_eq!(talk.ui.draft.editor().text(), "half a thought");
    assert_eq!(talk.ui.draft.editor().cursor(), "half a ".len());
}

#[test]
fn a_compaction_that_nobody_reports_on_still_ends_with_a_receipt() {
    // By hand there is no held message whose end could say it.
    for by in ["crash", "no_provider", "deadline"] {
        let mut talk = Talk::new("claude-sonnet-5");
        let call = talk.compact(None);
        talk.add(ce::INTERRUPTED, &[&call], json!({"by":by}), "gone");
        assert!(talk.activity().starts_with("Done ("));
        let ended = "Compaction ended without a summary";
        assert_eq!(talk.receipt().as_deref(), Some(ended), "{by}");
        // Its answer may still come. That is no news, and no other ending.
        let answer = json!({"status":"cancelled"});
        let done = talk.add(ce::MODEL_CALL_COMPLETED, &[&call], answer, "late");
        let late = json!({"scale":"manual","action":"compact_skipped","late":true});
        talk.add(context_gate::DECISION, &[&done], late, "A late result");
        assert_eq!(talk.receipt(), None);
        // Without a compaction, the same event says nothing about one.
        talk.add(ce::INTERRUPTED, &[&call], json!({"by":by}), "again");
        assert_eq!(talk.receipt(), None);
    }
}

#[test]
fn a_summary_does_not_ask_for_a_message_when_the_turn_goes_on_by_itself() {
    let mut talk = Talk::new("claude-sonnet-5");
    let ask = talk.ask();
    talk.add(minimal_loop::WAITING, &[&ask], json!({}), "a job runs");
    assert!(talk.ui.waiting());
    let call = talk.compact(None);
    talk.adopt(&call);
    assert!(talk.activity().starts_with("Waiting for results"));
    assert_eq!(talk.receipt().as_deref(), Some("Compacted"));
}

#[test]
fn escape_does_what_the_bar_says_before_it_stops_a_compaction() {
    let mut talk = Talk::new("claude-sonnet-5");
    talk.compact(None);
    let session = listener();

    // Reading further up: back to the bottom first.
    talk.press(&session, KeyCode::PageUp);
    assert!(talk.bar(60).contains("Esc to bottom"), "{}", talk.bar(60));
    talk.press(&session, KeyCode::Esc);
    assert_eq!(talk.ui.browsing.offset(), 0);
    // Choosing a command: the key is the list's.
    talk.press(&session, KeyCode::Char('/'));
    assert!(talk.bar(60).contains("Esc cancel"), "{}", talk.bar(60));
    talk.press(&session, KeyCode::Esc);
    talk.press(&session, KeyCode::Backspace);
    assert!(sent(session).is_empty(), "the compaction goes on");

    assert!(talk.bar(60).starts_with("Esc interrupt "));
    let session = listener();
    talk.press(&session, KeyCode::Esc);
    assert_eq!(sent(session).len(), 1);
}

#[test]
fn a_reason_too_long_for_its_place_shows_that_it_was_cut() {
    let mut talk = Talk::new("claude-sonnet-5");
    let call = talk.compact(None);
    talk.fail(&call, &"a long reason ".repeat(60));
    let frame = talk.frame(60, 24);
    let rows: Vec<&str> = frame
        .rows
        .iter()
        .map(|row| row.trim_end())
        .filter(|row| row.contains("long reason"))
        .collect();
    assert!(rows[0].starts_with("  Compaction failed: a long reason a"));
    assert!(rows.last().unwrap().ends_with('…'), "{rows:#?}");
}
