use super::super::*;
use super::*;
use crate::terminal_host::test_support::isolated;
use lattice::undo::{Back, Content};
use lattice::{core_events as ce, EventDraft, EventLog};
use ratatui::crossterm::event::KeyEvent;
use std::time::Instant;

impl UndoControls {
    fn wait(&mut self) {
        let begun = Instant::now();
        while !self.poll() {
            assert!(
                begun.elapsed() < Duration::from_secs(20),
                "nothing was read"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn talk(texts: &[&str]) -> EventLog {
    let mut log = EventLog::in_memory(ce::core_event_decls(), "s");
    for text in texts {
        let said = EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": text}));
        log.append(said, "ui").unwrap();
    }
    log
}

#[test]
fn a_point_is_chosen_then_looked_at_and_left_again() {
    let log = talk(&["one", "two", "three"]);
    let mut undo = UndoControls::default();
    undo.open(log.reader());
    assert!(matches!(undo.display().stage, UndoStage::Reading));
    // Nothing to choose from yet
    assert!(undo.key(KeyCode::Enter, None, None));
    undo.wait();
    assert!(matches!(undo.display().stage, UndoStage::Choosing));
    for (key, at) in [
        (KeyCode::Up, 0),
        (KeyCode::Down, 1),
        (KeyCode::Down, 2),
        (KeyCode::Down, 2),
        (KeyCode::Up, 1),
    ] {
        assert!(undo.key(key, None, None));
        assert_eq!(undo.display().selected, at);
    }
    undo.key(KeyCode::Enter, None, None);
    assert!(matches!(undo.display().stage, UndoStage::Looking));
    undo.wait();
    assert!(matches!(undo.display().stage, UndoStage::Confirming(_)));
    // Nothing goes back, so there is nothing to agree to
    undo.key(KeyCode::Enter, None, None);
    assert!(matches!(undo.display().stage, UndoStage::Confirming(_)));
    assert!(undo.key(KeyCode::Esc, None, None));
    assert!(matches!(undo.display().stage, UndoStage::Choosing));
    assert_eq!(undo.display().selected, 1);
    // What is read for a point that was left again is not shown
    undo.key(KeyCode::Enter, None, None);
    undo.key(KeyCode::Esc, None, None);
    std::thread::sleep(Duration::from_millis(50));
    assert!(!undo.poll());
    assert!(!undo.key(KeyCode::Esc, None, None), "closes the panel");
    for key in [KeyCode::PageUp, KeyCode::PageDown] {
        assert!(!undo.key(key, None, None), "scrolls the panel");
    }
    assert!(undo.key(KeyCode::Char('x'), None, None));
}

#[test]
fn nothing_is_asked_for_while_the_conversation_is_at_work() {
    let log = talk(&["one"]);
    let mut undo = UndoControls::default();
    undo.open(log.reader());
    undo.wait();
    let content = |text: &str| Content {
        sha256: text.into(),
        bytes: 1,
        mode: None,
    };
    undo.panel.stage = UndoStage::Confirming(Plan {
        back: vec![Back {
            path: "/f".into(),
            from: Some(content("a")),
            to: None,
            only_made: false,
        }],
        ..Default::default()
    });
    // Enter chose the point. Held down it would be the yes as well
    undo.key(KeyCode::Enter, None, None);
    assert_eq!(undo.display().problem, None);
    undo.key(KeyCode::Char('y'), None, Some("it is still at work"));
    let problem = undo.display().problem.clone();
    assert_eq!(problem.as_deref(), Some("Not now: it is still at work"));
    undo.key(KeyCode::Char('y'), None, None);
    assert!(undo.display().problem.as_ref().unwrap().contains("no live"));
    assert!(matches!(undo.display().stage, UndoStage::Confirming(_)));
}

#[test]
fn only_the_end_of_its_own_request_ends_it() {
    let mut undo = UndoControls::default();
    undo.panel.stage = UndoStage::Working;
    undo.request = "mine".into();
    // Opening it again does not lose what goes on
    undo.open(talk(&[]).reader());
    assert!(matches!(undo.display().stage, UndoStage::Working));
    let types = lattice::components::file_undo::manifest().events;
    let mut log = EventLog::in_memory(types, "s");
    let mut end = |name: &str| {
        let payload = json!({"request": name, "files": []});
        log.append(EventDraft::new(UNDONE, &[], payload), "undo")
            .unwrap()
    };
    undo.observe(&end("theirs"));
    assert!(matches!(undo.display().stage, UndoStage::Working));
    undo.observe(&end("mine"));
    assert!(matches!(undo.display().stage, UndoStage::Done(_)));
    assert!(undo.key(KeyCode::Enter, None, None), "still to be read");
    assert!(!undo.key(KeyCode::Esc, None, None), "closes the panel");
}

#[test]
fn a_long_message_is_named_by_its_beginning() {
    let said = |text: &str| {
        words(&What::Said {
            text: text.into(),
            images: vec![],
        })
    };
    assert_eq!(said(" one\n\n two\t"), "one two");
    assert_eq!(said(""), "a message without text");
    let long = said(&"字".repeat(100));
    assert_eq!(long, format!("{}…", "字".repeat(60)));
}

/// From the words of the person to the files on the disk and what the model
/// hears of it, in the assembly that ships.
#[test]
fn a_person_takes_back_what_the_model_wrote() {
    isolated(|| {
        let write = |n: &str, path: &str, content: &str| {
            json!({"status": "ok", "toolCalls": [{"id": n, "tool": "Write",
                "arguments": {"path": path, "content": content}}]})
        };
        let says = |text: &str| json!({"status": "ok", "text": text});
        let script = json!({"script": [
            write("1", "kept.txt", "first"), says("one done"),
            write("2", "kept.txt", "second"), write("3", "made/new.txt", "n"), says("two done"),
            says("I see"),
        ]});
        let cfg = PresetConfig {
            adapter: "scripted".into(),
            model: "scripted".into(),
            base_url: String::new(),
            key_env: String::new(),
            workspace: None,
            context_window: 64_000,
            usage_input_field: "input_tokens".into(),
            profile: None,
            entry_id: None,
            catalog_problems: vec![],
            system: "test".into(),
            thinking: None,
            scripted: Some(script),
            overlay: None,
            assembly: None,
            mcp: None,
        };
        std::fs::write("kept.txt", "mine").unwrap();
        let path = std::env::current_dir().unwrap().join("main.ledger");
        let session = Session::spawn("ui", move |tx| session_build::build(tx, &cfg, path)).unwrap();
        let mut ui = Ui::replayed(&[]);
        let until = |ui: &mut Ui, kind: &str| {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                let render = session.next_render_timeout(left).expect(kind);
                let found = matches!(&render, RenderEvent::Appended(e) if e.event_type == kind);
                fold_render(ui, render).unwrap();
                if found {
                    return;
                }
            }
        };
        let press = |ui: &mut Ui, key: KeyCode| {
            let quit = on_key(ui, Some(&session), KeyEvent::from(key), &Hit::default());
            assert!(!quit);
        };
        for text in ["the first thing", "the second thing"] {
            ui.draft.edit().set(text);
            press(&mut ui, KeyCode::Enter);
            run_slash(&mut ui, "/undo", Some(&session));
            assert!(ui.panel.active().is_none(), "not while it is at work");
            assert!(ui.flash.take().unwrap().contains("still at work"));
            until(&mut ui, ce::TURN_COMPLETED);
        }
        assert_eq!(std::fs::read_to_string("kept.txt").unwrap(), "second");

        run_slash(&mut ui, "/undo", Some(&session));
        ui.undo.wait();
        let chosen: Vec<_> = ui.undo.display().points.iter().map(|p| p.files).collect();
        assert_eq!(chosen, [2, 1]);
        // Held down, Enter comes many times
        for _ in 0..5 {
            press(&mut ui, KeyCode::Enter);
        }
        ui.undo.wait();
        for _ in 0..5 {
            press(&mut ui, KeyCode::Enter);
        }
        assert!(matches!(ui.undo.display().stage, UndoStage::Confirming(_)));
        // Ctrl-Y is something else, and not now if something has begun
        let ctrl = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
        on_key(&mut ui, Some(&session), ctrl, &Hit::default());
        assert!(matches!(ui.undo.display().stage, UndoStage::Confirming(_)));
        ui.domain.turns.activate();
        press(&mut ui, KeyCode::Char('y'));
        let problem = ui.undo.display().problem.clone().unwrap();
        assert_eq!(problem, "Not now: it is still at work");
        ui.domain.turns.quiescent(0);
        assert_eq!(std::fs::read_to_string("kept.txt").unwrap(), "second");
        press(&mut ui, KeyCode::Char('y'));
        assert!(ui.undo.is_working());
        // Nothing is sent in between
        press(&mut ui, KeyCode::Esc);
        ui.draft.edit().set("meanwhile");
        press(&mut ui, KeyCode::Enter);
        assert_eq!(ui.draft.editor().text(), "meanwhile");
        assert!(ui.flash.take().unwrap().contains("Files are going back"));
        // Nor what only looks like a command
        ui.draft.edit().set("/tmp/a is what I mean");
        press(&mut ui, KeyCode::Enter);
        assert_eq!(ui.draft.editor().text(), "/tmp/a is what I mean");
        assert!(ui.flash.take().unwrap().contains("Files are going back"));
        ui.draft.edit().set("");
        run_slash(&mut ui, "/undo", Some(&session));
        until(&mut ui, UNDONE);
        assert!(matches!(ui.undo.display().stage, UndoStage::Done(_)));
        assert_eq!(std::fs::read_to_string("kept.txt").unwrap(), "first");
        assert!(!std::path::Path::new("made").exists());
        press(&mut ui, KeyCode::Esc);
        assert!(ui.panel.active().is_none());
        until(&mut ui, ce::WAKE);

        // It started no turn, and is there in the next one
        let reader = session.log_reader();
        assert!(!ui.domain.turns.busy());
        ui.draft.edit().set("go on");
        press(&mut ui, KeyCode::Enter);
        until(&mut ui, ce::TURN_COMPLETED);
        let newest = |kind: &str| {
            let event = reader.scan_back_types(&[kind], |event, _| Ok(Some(event.clone())));
            event.unwrap().unwrap()
        };
        let note = newest(ce::WAKE);
        let summary = note.payload["summary"].as_str().unwrap();
        assert!(
            summary.starts_with("What Write and Edit did to 2 files since"),
            "{summary}"
        );
        let given = &newest(ce::MODEL_CALL_STARTED).payload["input"]["parts"];
        let given = given.as_array().unwrap();
        assert!(given.contains(&json!({"event": note.id})), "{given:?}");
        // The point that it makes is there, and takes all of it back
        run_slash(&mut ui, "/undo", Some(&session));
        ui.undo.wait();
        press(&mut ui, KeyCode::Down);
        press(&mut ui, KeyCode::Enter);
        ui.undo.wait();
        press(&mut ui, KeyCode::Char('y'));
        until(&mut ui, UNDONE);
        assert_eq!(std::fs::read_to_string("kept.txt").unwrap(), "second");
        assert_eq!(std::fs::read_to_string("made/new.txt").unwrap(), "n");
        session.shutdown();
    });
}

/// The part that does it is gone, and nobody will say how far it came.
#[test]
fn an_undo_whose_end_never_comes_is_given_up() {
    let mut undo = UndoControls::default();
    undo.give_up("x");
    assert!(undo.display().problem.is_none(), "nothing was going on");
    undo.panel.stage = UndoStage::Working;
    undo.give_up("the component that does it has crashed");
    assert!(!undo.is_working());
    let problem = undo.display().problem.clone().unwrap();
    assert!(problem.contains("has crashed. Look at them"), "{problem}");

    let mut ui = Ui::replayed(&[]);
    let part = |name: &str, component: &str| -> lattice::Assembled {
        (
            name.into(),
            component.into(),
            "",
            String::new(),
            false,
            vec![],
        )
    };
    ui.parts = vec![
        part("undo", lattice::components::file_undo::NAME),
        part("fs", "x"),
    ];
    let mut log = talk(&[]);
    let mut told = |ui: &mut Ui, kind: &str, payload: Value| {
        let event = EventDraft::new(kind, &[], payload);
        let event = log.append(event, "kernel").unwrap();
        fold_render(ui, RenderEvent::Appended(Box::new(event))).unwrap();
    };
    let crash = |name: &str| json!({"component": name, "processing": null, "detail": "d"});
    let failure = |name: &str| {
        json!({"code": "core.component_failed", "message": "m",
            "detail": {"component": name}})
    };
    for (kind, payload) in [
        (ce::COMPONENT_CRASHED, &crash as &dyn Fn(&str) -> Value),
        (ce::ERROR, &failure),
    ] {
        ui.undo = UndoControls::default();
        ui.undo.panel.stage = UndoStage::Working;
        told(&mut ui, kind, payload("fs"));
        assert!(ui.undo.is_working(), "{kind}");
        told(&mut ui, kind, payload("undo"));
        assert!(!ui.undo.is_working(), "{kind}");
        // Nothing is asked of it any more, or it would never be answered
        ui.undo.panel.stage = UndoStage::Confirming(Plan {
            directories: vec!["/d".into()],
            ..Default::default()
        });
        ui.undo.key(KeyCode::Char('y'), None, None);
        let problem = ui.undo.display().problem.clone().unwrap();
        assert!(problem.starts_with("Not now: the component"), "{problem}");
    }

    ui.undo = UndoControls::default();
    ui.undo.panel.stage = UndoStage::Working;
    fold_render(&mut ui, RenderEvent::LedgerFailed("full".into())).unwrap();
    assert!(!ui.undo.is_working());
}
