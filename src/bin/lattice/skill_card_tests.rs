//! The card for a skill, from the call of the model to the files, with the keys
//! of a person and a session of the product.
use super::*;
use crate::terminal_host::view::AuthorizationChoice as Choice;
use lattice::components::skill_library::asking::{AUTH_REQUESTED, DECISION};
use lattice::skills::Place;
use lattice::{EventEnvelope, LogReader};
use ratatui::crossterm::event::KeyEvent;
use std::path::{Path, PathBuf};
use std::time::Instant;

struct Talk {
    ui: Ui,
    session: Option<Session>,
    ledger: PathBuf,
}

impl Talk {
    /// Go on with what is in this ledger, or begin it.
    fn open(ledger: &Path) -> Self {
        let call = json!({
            "id": "a", "tool": "InstallSkill",
            "arguments": {"source": "./source", "reason": "to review"},
        });
        let script = json!([
            {"status": "ok", "toolCalls": [call]},
            {"status": "ok", "text": "done"},
        ]);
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
            scripted: Some(json!({ "script": script })),
            overlay: None,
            assembly: None,
            mcp: None,
        };
        let path = ledger.to_path_buf();
        let session = Session::spawn("ui", move |tx| session_build::build(tx, &cfg, path));
        let session = session.unwrap();
        let mut ui = Ui::replayed(&[]);
        let reader = session.log_reader();
        ui.replay_prefix(&reader, reader.snapshot_end()).unwrap();
        Self {
            ui,
            session: Some(session),
            ledger: ledger.to_path_buf(),
        }
    }

    fn session(&self) -> &Session {
        self.session.as_ref().unwrap()
    }

    fn reader(&self) -> LogReader {
        self.session().log_reader()
    }

    fn until(&mut self, kind: &str) -> EventEnvelope {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let session = self.session.as_ref().unwrap();
            let left = deadline.saturating_duration_since(Instant::now());
            let render = session.next_render_timeout(left).expect(kind);
            let found = match &render {
                RenderEvent::Appended(event) if event.event_type == kind => Some(event.clone()),
                _ => None,
            };
            permission_actions::observe(&mut self.ui, &render, session);
            fold_render(&mut self.ui, render).unwrap();
            if let Some(event) = found {
                return *event;
            }
        }
    }

    fn press(&mut self, key: KeyCode) {
        let size = ratatui::backend::TestBackend::new(100, 45);
        let hit = draw(&mut Terminal::new(size).unwrap(), &self.ui).unwrap();
        let session = self.session.as_ref();
        on_key(&mut self.ui, session, KeyEvent::from(key), &hit);
    }

    /// For more than the second in which keys were meant for something else.
    fn looks_a_while(&mut self) {
        self.ui.domain.authorizations.settle();
    }

    fn told(&self) -> &str {
        self.ui.flash.as_deref().unwrap_or_default()
    }

    fn selected(&self) -> Choice {
        self.ui.authorization_prompt().unwrap().unwrap().selected
    }

    fn page(&self) -> String {
        snapshot(&self.ui, 100, 45).rows.join("\n")
    }

    fn close(mut self) {
        self.session.take().unwrap().shutdown();
    }
}

fn library() -> PathBuf {
    Place::of_person().skills()
}

/// Long enough to be kept in a file beside the ledger.
fn a_long_skill() {
    let lines: Vec<_> = (0..2000).map(|n| format!("Step {n} of it.")).collect();
    let front = "---\nname: review\ndescription: Reviews.\n---\n";
    std::fs::create_dir_all("source").unwrap();
    std::fs::write("source/SKILL.md", format!("{front}{}\n", lines.join("\n"))).unwrap();
    std::fs::write("source/check.sh", "#!/bin/sh\n").unwrap();
}

#[test]
fn a_person_reads_a_skill_to_its_end_and_installs_it() {
    test_support::isolated(|| {
        a_long_skill();
        let mut talk = Talk::open(Path::new("talk.ledger"));
        talk.session().send_text("find me a skill");
        let question = talk.until(AUTH_REQUESTED);
        assert!(question.payload["instructions"]["file"].is_string());
        let page = talk.page();
        assert!(page.contains("Install the skill review?"), "{page}");
        assert!(page.contains("It has 1 other file, a script."), "{page}");
        assert!(page.contains("Install only what you trust"), "{page}");
        assert!(page.contains("  Install it for all projects"), "{page}");
        assert!(page.contains("> Refuse request"), "{page}");
        assert!(!page.contains("Allow"), "{page}");
        let choices = || vec![Choice::Once, Choice::Refuse];
        let prompt = talk.ui.authorization_prompt().unwrap().unwrap();
        assert_eq!(prompt.choices, choices());
        let mut seen = String::new();
        for _ in 0..200 {
            talk.press(KeyCode::PageDown);
            seen += &talk.page();
        }
        assert!(seen.contains("│ name: review") && seen.contains("│ Step 0 of it."));
        let page = talk.page();
        assert!(page.contains("│ Step 1999 of it."), "{page}");
        assert!(page.contains("> Refuse request"), "{page}");

        assert!(!library().join("review").exists());
        talk.looks_a_while();
        talk.press(KeyCode::Up);
        talk.press(KeyCode::Enter);
        assert_eq!(talk.until(DECISION).payload["verdict"], "granted");
        talk.until(core_events::TURN_COMPLETED);
        assert!(library().join("review/check.sh").is_file());
        assert!(!talk.page().contains("Install the skill review?"));
        talk.close();
    });
}

#[test]
fn enter_alone_refuses_it() {
    test_support::isolated(|| {
        a_long_skill();
        let mut talk = Talk::open(Path::new("talk.ledger"));
        talk.session().send_text("find me a skill");
        talk.until(AUTH_REQUESTED);
        talk.looks_a_while();
        talk.press(KeyCode::Enter);
        assert_eq!(talk.until(DECISION).payload["verdict"], "refused");
        talk.until(core_events::TURN_COMPLETED);
        assert!(std::fs::read_dir(library()).unwrap().next().is_none());
        talk.close();
    });
}

/// What was fetched is gone, so there is nothing left to agree to.
#[test]
fn a_card_does_not_come_back_after_lattice_was_killed() {
    test_support::isolated(|| {
        a_long_skill();
        let mut talk = Talk::open(Path::new("talk.ledger"));
        talk.session().send_text("find me a skill");
        talk.until(AUTH_REQUESTED);
        // As it is on the disk when nothing more is written
        let left = Path::new("left.ledger");
        copy(&talk.ledger, left);
        talk.close();
        let mut again = Talk::open(left);
        if again.reader().snapshot_end() == 0 {
            panic!("nothing was copied");
        }
        // Said at the start, or just about to be
        let is_said = |reader: &LogReader| {
            let said = reader.scan_back_types(&[DECISION], |event, _| {
                Ok(Some(event.payload["verdict"] == "expired"))
            });
            said.unwrap() == Some(true)
        };
        if again.ui.pending_auth().is_some() {
            again.until(DECISION);
        }
        assert!(is_said(&again.reader()));
        assert!(again.ui.pending_auth().is_none());
        let page = again.page();
        assert!(!page.contains("Install the skill review?"), "{page}");
        assert!(page.contains("The skill was not installed"), "{page}");
        assert!(!library().join("review").exists());
        again.close();
    });
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        match entry.file_type().unwrap().is_dir() {
            true => copy(&entry.path(), &to),
            false => drop(std::fs::copy(entry.path(), to).unwrap()),
        }
    }
}

#[test]
fn what_cannot_be_shown_cannot_be_installed() {
    test_support::isolated(|| {
        a_long_skill();
        let mut talk = Talk::open(Path::new("talk.ledger"));
        talk.session().send_text("find me a skill");
        let question = talk.until(AUTH_REQUESTED);
        let file = question.payload["instructions"]["file"].as_str().unwrap();
        std::fs::remove_file(talk.ledger.join("documents").join(file)).unwrap();
        let prompt = talk.ui.authorization_prompt().unwrap().unwrap();
        assert_eq!(prompt.choices, [Choice::Refuse]);
        let page = talk.page();
        assert!(page.contains("cannot be read here"), "{page}");
        talk.looks_a_while();
        talk.press(KeyCode::Up);
        talk.press(KeyCode::Enter);
        assert_eq!(talk.until(DECISION).payload["verdict"], "refused");
        assert!(!library().join("review").exists());
        talk.close();
    });
}

/// The rules for the keys are those of any card. A yes to this one puts files on
/// the disk, so it must not come from keys that were meant for something else.
#[test]
fn no_key_that_was_on_its_way_installs_a_skill() {
    test_support::isolated(|| {
        a_long_skill();
        let mut talk = Talk::open(Path::new("talk.ledger"));
        talk.session().send_text("find me a skill");
        talk.until(AUTH_REQUESTED);

        // The card has only just come
        for key in [KeyCode::Up, KeyCode::Enter, KeyCode::Up, KeyCode::Enter] {
            talk.press(key);
            assert!(talk.told().contains("too soon"), "{}", talk.told());
            assert_eq!(talk.selected(), Choice::Refuse);
        }
        // The letters that used to answer a card, and others
        for letter in "fpiyn".chars() {
            talk.press(KeyCode::Char(letter));
        }
        assert_eq!(talk.ui.input(), "fpiyn");
        assert!(talk.ui.pending_auth().is_some());

        // Somebody chooses it, and then writes something instead
        talk.looks_a_while();
        talk.press(KeyCode::Up);
        assert_eq!(talk.selected(), Choice::Once);
        talk.press(KeyCode::Char('!'));
        assert_eq!(talk.selected(), Choice::Refuse);
        talk.press(KeyCode::Enter);
        assert!(talk.told().contains("too soon"), "{}", talk.told());
        assert!(talk.ui.pending_auth().is_some());
        assert!(!library().join("review").exists());

        // Enter once more, when the card has just gone, does not send that
        talk.looks_a_while();
        talk.press(KeyCode::Enter);
        assert!(talk.ui.pending_auth().is_none());
        talk.press(KeyCode::Enter);
        assert!(talk.told().contains("just gone"), "{}", talk.told());
        assert_eq!(talk.ui.input(), "fpiyn!");
        assert_eq!(talk.until(DECISION).payload["verdict"], "refused");
        talk.until(core_events::TURN_COMPLETED);
        // Those of the person, and not the copies that are passed on
        let mut said = talk.reader().replay(1).unwrap();
        said.retain(|event| event.event_type == core_events::USER_MESSAGE && event.source == "ui");
        assert_eq!(said.len(), 1);
        assert_eq!(said[0].payload["text"], "find me a skill");
        assert!(!library().join("review").exists());
        talk.close();
    });
}
