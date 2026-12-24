use super::super::*;
use super::*;
use crate::terminal_host::test_support::isolated;
use lattice::undo::{Back, Content};
use lattice::{core_events as ce, EventDraft, EventLog};
use ratatui::crossterm::event::KeyEvent;
use std::time::Instant;

impl UndoControls {
    /// The message that is chosen had this image, too.
    pub(in crate::terminal_host) fn with_image(&mut self, image: Value) {
        let point = &mut self.panel.points[self.panel.selected];
        let What::Said { images, .. } = &mut point.what else {
            panic!("no message");
        };
        images.push(image);
    }

    /// Until something has been read.
    pub(in crate::terminal_host) fn wait(&mut self) {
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

fn ran(command: &str) -> undo::Ran {
    undo::Ran {
        call: command.into(),
        command: command.into(),
    }
}

fn consumed(outcome: Outcome) -> bool {
    matches!(outcome, Outcome::Consumed)
}

fn left(outcome: Outcome) -> bool {
    matches!(outcome, Outcome::Unhandled)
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
    undo.open(log.reader(), false);
    assert!(matches!(undo.display().stage, UndoStage::Reading));
    // Nothing to choose from yet
    assert!(consumed(undo.key(KeyCode::Enter, None, None)));
    undo.wait();
    assert!(matches!(undo.display().stage, UndoStage::Choosing));
    for (key, at) in [
        (KeyCode::Up, 0),
        (KeyCode::Down, 1),
        (KeyCode::Down, 2),
        (KeyCode::Down, 2),
        (KeyCode::Up, 1),
    ] {
        assert!(consumed(undo.key(key, None, None)));
        assert_eq!(undo.display().selected, at);
    }
    undo.key(KeyCode::Enter, None, None);
    assert!(matches!(undo.display().stage, UndoStage::Looking));
    undo.wait();
    assert!(matches!(undo.display().stage, UndoStage::Confirming(_)));
    // Nothing goes back, so there is nothing to agree to
    undo.key(KeyCode::Enter, None, None);
    assert!(matches!(undo.display().stage, UndoStage::Confirming(_)));
    assert!(consumed(undo.key(KeyCode::Esc, None, None)));
    assert!(matches!(undo.display().stage, UndoStage::Choosing));
    assert_eq!(undo.display().selected, 1);
    // What is read for a point that was left again is not shown
    undo.key(KeyCode::Enter, None, None);
    undo.key(KeyCode::Esc, None, None);
    std::thread::sleep(Duration::from_millis(50));
    assert!(!undo.poll());
    assert!(left(undo.key(KeyCode::Esc, None, None)), "closes the panel");
    for key in [KeyCode::PageUp, KeyCode::PageDown] {
        assert!(left(undo.key(key, None, None)), "scrolls the panel");
    }
    assert!(consumed(undo.key(KeyCode::Char('x'), None, None)));
}

#[test]
fn nothing_is_asked_for_while_the_conversation_is_at_work() {
    let log = talk(&["one"]);
    let mut undo = UndoControls::default();
    undo.open(log.reader(), false);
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
    undo.panel.ways = vec![UndoWay::Files];
    undo.known = undo::newest_turn(&log.reader()).unwrap();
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
    undo.open(talk(&[]).reader(), false);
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
    assert!(
        consumed(undo.key(KeyCode::Enter, None, None)),
        "still to be read"
    );
    assert!(left(undo.key(KeyCode::Esc, None, None)), "closes the panel");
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
        // Files and conversation is for whoever keeps the conversations
        press(&mut ui, KeyCode::Char('y'));
        assert_eq!(ui.navigation.take(), Some(Navigation::Undo));
        press(&mut ui, KeyCode::Left);
        press(&mut ui, KeyCode::Char('y'));
        assert!(ui.undo.is_working());
        // Nothing is sent in between
        press(&mut ui, KeyCode::Esc);
        ui.draft.edit().set("meanwhile");
        press(&mut ui, KeyCode::Enter);
        assert_eq!(ui.draft.editor().text(), "meanwhile");
        assert!(ui.flash.take().unwrap().contains("Files are going back"));
        // Nor what only looks like a command
        let image = json!({"file": "a.png", "mediaType": "image/png", "name": "a"});
        ui.draft
            .compose("/tmp/a is what I mean", vec![image.clone()]);
        press(&mut ui, KeyCode::Enter);
        let text = ui.draft.editor().expanded().into_owned();
        assert!(text.starts_with("/tmp/a is what I mean"), "{text}");
        assert_eq!(ui.draft.references(), [image]);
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
    undo.next = Some(Navigation::Undo);
    undo.give_up("the component that does it has crashed");
    assert!(!undo.is_working());
    assert_eq!(undo.next, None, "the conversation does not go back alone");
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
        ui.undo.panel.ways = vec![UndoWay::Files];
        ui.undo.key(KeyCode::Char('y'), None, None);
        let problem = ui.undo.display().problem.clone().unwrap();
        assert!(problem.starts_with("Not now: the component"), "{problem}");
    }

    ui.undo = UndoControls::default();
    ui.undo.panel.stage = UndoStage::Working;
    fold_render(&mut ui, RenderEvent::LedgerFailed("full".into())).unwrap();
    assert!(!ui.undo.is_working());
}

/// The files first, and only then the conversation. What the ledger says of
/// them is for the model there as well.
#[test]
fn the_conversation_waits_for_the_files() {
    let types = lattice::components::file_undo::manifest().events;
    let mut log = EventLog::in_memory(types, "s");
    for (error, goes_on) in [(None, true), (Some("nothing was done"), false)] {
        let mut undo = UndoControls {
            log: Some(talk(&[]).reader()),
            ..Default::default()
        };
        undo.panel.points = vec![Point {
            seq: 7,
            time: String::new(),
            what: What::Said {
                text: "do it".into(),
                images: vec![json!("image")],
            },
            files: 1,
        }];
        undo.panel.ways = vec![UndoWay::Both];
        undo.panel.stage = UndoStage::Confirming(Plan {
            left: vec![undo::Left {
                path: "/left".into(),
                why: undo::Why::Changed,
            }],
            back: vec![Back {
                path: "/back".into(),
                from: None,
                to: None,
                only_made: false,
            }],
            commands: vec![ran("run")],
            experts: 1,
            elsewhere: vec![undo::Elsewhere {
                ledger: "/other.ledger".into(),
                done: DoneSince {
                    files: vec!["/elsewhere".into()],
                    commands: vec![ran("there")],
                    experts: 2,
                },
            }],
            ..Default::default()
        });
        let outcome = undo.key(KeyCode::Char('y'), None, None);
        assert!(matches!(outcome, Outcome::Navigate(Navigation::Undo)));
        assert_eq!(undo.next(), None, "it has not begun");
        undo.panel.stage = UndoStage::Working;
        undo.request = "mine".into();
        assert_eq!(undo.next(), None, "they are going back");
        let mut end = json!({"request": "mine", "files": [
            {"path": "/back", "done": true}, {"path": "/stayed", "done": false, "why": "w"}]});
        if let Some(error) = error {
            end["error"] = json!(error);
        }
        undo.observe(
            &log.append(EventDraft::new(UNDONE, &[], end), "undo")
                .unwrap(),
        );
        let next = undo.next();
        assert_eq!(undo.next(), None, "once");
        if !goes_on {
            assert_eq!(next, None);
            continue;
        }
        let Some(Navigation::Branch {
            through,
            draft,
            done_since,
        }) = next
        else {
            panic!("{next:?}");
        };
        assert_eq!((through, &*draft.text), (6, "do it"));
        assert_eq!(draft.images, [json!("image")]);
        let files = ["/elsewhere", "/left", "/stayed"].map(PathBuf::from);
        assert_eq!(done_since.files, files);
        assert_eq!(done_since.commands, [ran("there"), ran("run")]);
        assert_eq!(done_since.experts, 3);
    }
}

/// Whoever chose files and conversation, and then something else, gets that.
#[test]
fn an_earlier_choice_is_forgotten() {
    let log = talk(&["one"]);
    let mut undo = UndoControls::default();
    let branch = || {
        Some(Navigation::Branch {
            through: 1,
            draft: Message::default(),
            done_since: DoneSince::default(),
        })
    };
    undo.next = branch();
    undo.open(log.reader(), true);
    assert_eq!(undo.next, None);
    undo.wait();
    undo.panel.stage = UndoStage::Confirming(Plan::default());
    undo.panel.ways = vec![UndoWay::Files];
    undo.next = branch();
    undo.known = undo::newest_turn(&log.reader()).unwrap();
    undo.key(KeyCode::Char('y'), None, None);
    assert_eq!(undo.next, None);
    // Each point begins with the first way again
    undo.panel.way = 2;
    undo.panel.stage = UndoStage::Choosing;
    undo.key(KeyCode::Enter, None, None);
    undo.wait();
    assert_eq!(undo.display().way, 0);
}

#[test]
fn a_conversation_in_one_file_cannot_go_back_itself() {
    let mut undo = UndoControls::default();
    // In memory it is no folder either
    undo.open(talk(&["one"]).reader(), true);
    undo.wait();
    undo.key(KeyCode::Enter, None, None);
    undo.wait();
    assert_eq!(undo.display().ways, []);
    assert!(undo.display().only_files.unwrap().contains("in one file"));
}

/// The page that opens by itself has one key that leads back, and none that one
/// types.
#[test]
fn only_control_o_leads_back() {
    let mut undo = UndoControls::default();
    assert_eq!(undo.way_back(), None);
    undo.arrive("/from".into(), None, DoneSince::default());
    let there = || Some(Navigation::Main("/from".into()));
    assert_eq!(undo.way_back(), there());
    assert!(consumed(undo.key(KeyCode::Char('o'), None, None)));
    assert!(
        left(undo.key(KeyCode::Enter, None, None)),
        "closes the page"
    );
    undo.panel.stage = UndoStage::Choosing;
    assert_eq!(undo.way_back(), there());
    undo.panel.stage = UndoStage::Confirming(Plan::default());
    assert_eq!(undo.way_back(), None);
}

/// Shift and Tab come as one key, with Shift named as well.
#[test]
fn shift_tab_chooses_the_other_way_round() {
    let mut ui = Ui::replayed(&[]);
    ui.panel.show(panels::AT_UNDO);
    ui.undo.panel.stage = UndoStage::Confirming(Plan::default());
    ui.undo.panel.ways = vec![UndoWay::Both, UndoWay::Conversation, UndoWay::Files];
    for key in [
        KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
        KeyEvent::new(KeyCode::Tab, KeyModifiers::SHIFT),
    ] {
        ui.undo.panel.way = 0;
        on_key(&mut ui, None, key, &Hit::default());
        assert_eq!(ui.undo.display().chosen_way(), Some(UndoWay::Files));
    }
}

/// Files go back, or the part that does it is gone. The conversation alone can
/// go back without that part.
#[test]
fn what_is_in_the_way_is_said() {
    let mut ui = Ui::replayed(&[]);
    assert_eq!(tabs::occupied(&ui), None);
    ui.undo.panel.stage = UndoStage::Working;
    assert_eq!(tabs::occupied(&ui), Some("files are going back"));
    ui.undo.give_up("it has stopped");
    ui.undo.log = Some(talk(&[]).reader());
    ui.undo.panel.points = vec![Point {
        seq: 2,
        time: String::new(),
        what: What::Said {
            text: "x".into(),
            images: vec![],
        },
        files: 0,
    }];
    ui.undo.panel.stage = UndoStage::Confirming(Plan::default());
    ui.undo.panel.ways = vec![UndoWay::Both, UndoWay::Conversation];
    ui.undo.key(KeyCode::Char('y'), None, None);
    let problem = ui.undo.display().problem.clone();
    assert_eq!(problem.as_deref(), Some("Not now: it has stopped"));
    ui.undo.panel.way = 1;
    let outcome = ui.undo.key(KeyCode::Char('y'), None, None);
    assert!(matches!(
        outcome,
        Outcome::Navigate(Navigation::Branch { through: 1, .. })
    ));
}

/// A timer began something while the page was open. The page does not know.
#[test]
fn an_old_page_is_not_agreed_to() {
    let mut log = talk(&["one", "two"]);
    let mut undo = UndoControls::default();
    undo.open(log.reader(), true);
    undo.wait();
    undo.key(KeyCode::Enter, None, None);
    undo.wait();
    undo.panel.ways = vec![UndoWay::Conversation];
    let said = EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": "three"}));
    log.append(said, "ui").unwrap();
    assert!(consumed(undo.key(KeyCode::Char('y'), None, None)));
    undo.wait();
    assert!(matches!(undo.display().stage, UndoStage::Choosing));
    assert_eq!(undo.display().points.len(), 3);
    let problem = undo.display().problem.clone().unwrap();
    assert!(problem.contains("Look at it again"), "{problem}");
}

/// Whoever goes on typing has closed the page, and still hears of it.
#[test]
fn a_failure_is_told_without_the_page() {
    let types = lattice::components::file_undo::manifest().events;
    let mut log = EventLog::in_memory(types, "s");
    for is_open in [true, false] {
        let mut ui = Ui::replayed(&[]);
        if is_open {
            ui.panel.show(panels::AT_UNDO);
        }
        ui.undo.panel.stage = UndoStage::Working;
        ui.undo.request = "mine".into();
        let end = json!({"request": "mine", "files": [], "error": "it was refused"});
        let end = log
            .append(EventDraft::new(UNDONE, &[], end), "undo")
            .unwrap();
        fold_render(&mut ui, RenderEvent::Appended(Box::new(end))).unwrap();
        let told = (!is_open).then_some("Nothing went back: it was refused");
        assert_eq!(ui.flash.as_deref(), told);
        let is_kept = ui
            .entries()
            .iter()
            .any(|entry| matches!(entry, Entry::Error(_)));
        assert_eq!(is_kept, !is_open);
    }
}
