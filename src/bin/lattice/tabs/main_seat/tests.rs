use super::*;
use crate::terminal_host::tabs::tests::{config, finish, start, ui_for};
use crate::terminal_host::test_support::isolated;
use lattice::components::context_gate::{EFFORT_CHANNEL, MODEL_CHANNEL};
use lattice::components::operation_policy;
use lattice::EventLog;

/// A terminal in the middle of a conversation, in a home of its own.
struct Place {
    tabs: Tabs<'static>,
    ui: Ui,
    ledger: PathBuf,
}

impl Place {
    fn new() -> Self {
        let answer = |n| json!({"status": "ok", "text": format!("answer {n}")});
        Self::with((1..9).map(answer).collect())
    }

    fn with(script: Value) -> Self {
        let directory = lattice::ledgers::dir(&startup::home());
        std::fs::create_dir_all(&directory).unwrap();
        let ledger = directory.join("20200101-000000-tui.ledger");
        let mut cfg = config();
        cfg.scripted = Some(json!({ "script": script }));
        cfg.system = "You are {model}.".into();
        let session = start(&ledger, &cfg);
        let mut ui = ui_for(&cfg);
        let tabs = Tabs::interactive(session, cfg, &ledger, &mut ui, false);
        Self { tabs, ui, ledger }
    }

    fn say(&mut self, text: &str) {
        self.ui.domain.turns.activate();
        self.tabs.session().send_text(text);
        finish(self.tabs.session(), &mut self.ui);
        self.ui.domain.turns.quiescent(self.ui.tick);
    }

    fn end(&self) -> u64 {
        self.tabs.session().log_reader().snapshot_end()
    }

    fn stream(&self) -> String {
        self.tabs.session().log_reader().stream().to_string()
    }

    fn shows(&self, text: &str) -> bool {
        let rows = crate::terminal_host::snapshot(&self.ui, 120, 60).rows;
        // Not what is typed, which is below it.
        rows[..rows.len() - 5].join("\n").contains(text)
    }

    /// Let the terminal run until the change is through, one way or the other.
    fn settle(&mut self) {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while self.tabs.switching.is_some()
            || self.tabs.pending.is_some()
            || !self.tabs.restore_queue.is_empty()
        {
            assert!(std::time::Instant::now() < deadline);
            self.tabs.drain(&mut self.ui).unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The same for a tab that begins with a question, until that is answered.
    /// `settle` may have taken in the end of the turn already.
    fn settle_with_turn(&mut self) {
        self.settle();
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while !self.ui.domain.turns.history().done {
            assert!(std::time::Instant::now() < deadline);
            self.tabs.drain(&mut self.ui).unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Until the other conversation is open, without taking it.
    fn wait_ready(&self) {
        while !self.tabs.workers.iter().all(|worker| worker.is_finished()) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn branch(&mut self, through: u64, draft: &str) {
        let draft = said(draft);
        let branch = to(through, draft);
        assert!(
            self.tabs.navigate(&mut self.ui, branch),
            "{:?}",
            self.ui.flash
        );
        self.settle();
        self.arrived();
    }

    /// Whether the page is there that says so in a new conversation. Closes it.
    fn arrived(&mut self) -> bool {
        let is_there = matches!(self.ui.undo.display().stage, UndoStage::Arrived { .. });
        assert_eq!(is_there, self.ui.panel.is_visible());
        self.ui.panel.close();
        is_there
    }

    fn go_to(&mut self, ledger: &Path) {
        let there = Navigation::Main(ledger.to_path_buf());
        assert!(
            self.tabs.navigate(&mut self.ui, there),
            "{:?}",
            self.ui.flash
        );
        self.settle();
    }

    fn turn_effort(&mut self, value: &str) {
        self.tabs.session().set_effort(json!(value));
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let reader = self.tabs.session().log_reader();
        let last = || {
            let last = reader.scan_back_types(&[core_events::EXTERNAL_INPUT], |event, _| {
                let effort = event.payload["channel"] == EFFORT_CHANNEL;
                Ok(effort.then(|| event.payload["value"].clone()))
            });
            last.unwrap()
        };
        while last() != Some(json!(value)) {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        // As the dial does it
        self.ui.domain.model.fixture_effort().now = Some(value.into());
    }

    /// The model and the effort of a request, after saying something.
    fn runs_at(&mut self) -> (String, Value) {
        self.say("go on");
        let reader = self.tabs.session().log_reader();
        let types = [core_events::MODEL_CALL_STARTED];
        let request = reader.scan_back_types(&types, |event, _| {
            Ok((event.source == "ctx").then(|| event.payload.clone()))
        });
        let request = request.unwrap().unwrap();
        let model = request["model"].as_str().unwrap().to_string();
        let system = DocRef::of(&request["system"]).unwrap();
        let system = std::fs::read_to_string(reader.shelves().unwrap().find(&system)).unwrap();
        assert!(system.contains(&format!("You are {model}.")), "{system}");
        (model, request["thinking"].clone())
    }

    /// To this conversation, if it is not the one on screen already.
    fn go_back(&mut self, ledger: &Path) {
        if self.tabs.ledger != ledger {
            self.go_to(ledger);
        }
    }

    fn close(mut self) {
        self.tabs.release_sessions().finish();
    }
}

fn to(through: u64, draft: Message) -> Navigation {
    Navigation::Branch {
        through,
        draft,
        done_since: DoneSince::default(),
    }
}

fn said(text: &str) -> Message {
    Message {
        text: text.into(),
        images: Vec::new(),
    }
}

fn ledgers() -> Vec<PathBuf> {
    let found = std::fs::read_dir(lattice::ledgers::dir(&startup::home())).unwrap();
    let mut found: Vec<_> = found.map(|entry| entry.unwrap().path()).collect();
    found.retain(|path| path.extension().is_some_and(|e| e == "ledger"));
    found.sort();
    found
}

fn history(ledger: &Path) -> String {
    let reader = lattice::LogReader::segmented_snapshot(ledger).unwrap();
    serde_json::to_string(&reader.replay(1).unwrap()).unwrap()
}

#[test]
fn a_person_goes_on_in_a_branch_and_back_again() {
    isolated(|| {
        let mut place = Place::new();
        place.say("the first thing");
        let through = place.end();
        place.say("the second thing");
        let first = place.stream();
        assert!(place
            .tabs
            .navigate(&mut place.ui, Navigation::Open("aside".into())));
        place.settle_with_turn();
        // From a side conversation too, the main one is what changes.
        assert_eq!(place.tabs.active, 1);

        place.branch(through, "the second thing, again");
        assert_eq!(place.ui.flash, None);
        assert_eq!(place.tabs.seats.len(), 1, "side conversations stay behind");
        assert_ne!(place.stream(), first);
        assert_eq!(place.ui.domain.stream_id, place.stream());
        assert_eq!(place.ui.draft.editor().text(), "the second thing, again");
        assert!(place.shows("the first thing") && !place.shows("the second thing"));
        assert!(!place.ui.domain.turns.busy());
        // What is left is closed and does not change any more.
        for closing in place.tabs.closing.drain(..) {
            closing.join().unwrap();
        }
        let left = history(&place.ledger);
        assert!(left.contains("the second thing"));

        let branch = place.tabs.ledger.clone();
        assert_eq!(ledgers(), [place.ledger.clone(), branch.clone()]);
        let latest = |which| startup::ledger_for(&startup::home(), which).unwrap().0;
        use crate::cli::Resume;
        assert_eq!(latest(Resume::Latest), branch);
        let name = branch.file_stem().unwrap().to_str().unwrap();
        assert_eq!(latest(Resume::Named(name.into())), branch);

        place.say("something else");
        assert!(place.shows("something else"));
        assert_eq!(history(&place.ledger), left, "the first one changed");

        // Back, with everything that was there.
        let ledger = place.ledger.clone();
        place.go_to(&ledger);
        assert_eq!(place.ui.flash, None);
        assert_eq!(place.stream(), first);
        assert!(place.shows("the second thing") && !place.shows("something else"));
        assert_eq!(place.tabs.seats.len(), 2, "with its side conversation");
        // And once more to the branch, which has a history of its own by now.
        place.go_to(&branch);
        assert_eq!(place.ui.flash, None);
        assert!(place.shows("the first thing") && place.shows("something else"));
        assert!(!place.shows("the second thing"));
        place.say("and more");

        let mut ended = place.tabs.release_sessions();
        let (session, ledger) = ended.take_main().unwrap();
        assert_eq!(ledger, branch);
        session.shutdown();
        ended.finish();
        // Each was noted in the index under its own name.
        let index = lattice::ledgers::dir(&startup::home()).join("index.jsonl");
        let index = std::fs::read_to_string(index).unwrap();
        let entries: Vec<Value> = index
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        for (path, turns) in [(&place.ledger, 2), (&branch, 2)] {
            let file = path.file_name().unwrap().to_str().unwrap();
            let entry = entries.iter().rfind(|entry| entry["file"] == file).unwrap();
            assert_eq!(entry["title"], "the first thing");
            assert_eq!(entry["turns"], turns);
            let stream = EventLog::stream_of(path).unwrap();
            assert_eq!(entry["stream"], stream);
        }
    });
}

#[test]
fn a_conversation_with_something_going_on_is_not_left() {
    isolated(|| {
        let mut place = Place::new();
        place.say("one");
        let through = place.end();
        let refused = |place: &mut Place, why: &str| {
            let draft = Message::default();
            let branch = to(through, draft);
            assert!(!place.tabs.navigate(&mut place.ui, branch));
            assert!(place.tabs.switching.is_none());
            let told = place.ui.flash.take().unwrap();
            assert!(told.contains(why), "{told}");
        };
        place.ui.domain.turns.activate();
        refused(&mut place, "still at work");
        place.ui.domain.turns.quiescent(0);
        let question = vec![("question".to_string(), "call".to_string())];
        place.ui.domain.authorizations.restore(question);
        refused(&mut place, "waits for your answer");
        place.ui.domain.authorizations.restore(Vec::new());
        let rows = |kind| {
            crate::terminal_host::background_state::History::new(vec![
                crate::terminal_host::background_state::HistoricalRow {
                    kind,
                    key: format!("{kind}:1"),
                    reference: None,
                    label: kind.to_string(),
                    standing: matches!(kind, "timer" | "watch"),
                    fires: 0,
                    ledger: None,
                },
            ])
        };
        for kind in ["command", "expert"] {
            place.ui.domain.background.restore(rows(kind), 0);
            refused(&mut place, "work in the background");
        }
        place.ui.domain.background.restore(rows("timer"), 0);
        // Typed in a tab that is not on screen
        place.ui.draft.edit().set("not sent");
        let aside = Navigation::Open(String::new());
        assert!(place.tabs.navigate(&mut place.ui, aside));
        place.settle();
        assert_eq!(place.tabs.active, 1);
        refused(&mut place, "have not sent");
        assert!(place.tabs.navigate(&mut place.ui, Navigation::Parent));
        place.ui.draft.edit().set("");
        // The rest of it can go on or stop at any time.
        for kind in ["timer", "watch"] {
            place.ui.domain.background.restore(rows(kind), 0);
            let stream = place.stream();
            place.branch(through, "");
            assert_ne!(place.stream(), stream, "{kind}");
        }
        place.close();
    });
}

#[test]
fn a_change_that_does_not_come_about_leaves_everything_as_it_was() {
    isolated(|| {
        let mut place = Place::new();
        place.say("one");
        let (stream, end) = (place.stream(), place.end());
        place.ui.draft.edit().set("not sent yet");
        let stays = |place: &mut Place, why: &str| {
            let told = place.ui.flash.take().unwrap();
            assert!(told.contains(why), "{told}");
            assert_eq!(place.stream(), stream);
            assert_eq!(place.ui.draft.editor().text(), "not sent yet");
            for closing in place.tabs.closing.drain(..) {
                closing.join().unwrap();
            }
            assert_eq!(ledgers(), std::slice::from_ref(&place.ledger));
        };
        place.branch(end + 1000, "other");
        stays(&mut place, "before event");
        let nowhere = place.ledger.with_file_name("nowhere.ledger");
        place.go_to(&nowhere);
        stays(&mut place, "Could not open");
        // A turn that began while the branch was being opened
        let draft = said("other");
        let branch = to(end, draft);
        assert!(place.tabs.navigate(&mut place.ui, branch));
        let again = Navigation::Main(nowhere);
        assert!(!place.tabs.navigate(&mut place.ui, again));
        assert!(place.ui.flash.take().unwrap().contains("still opening"));
        place.ui.domain.turns.activate();
        place.settle();
        stays(&mut place, "still at work");
        place.ui.domain.turns.quiescent(0);
        place.ui.draft.edit().set("");
        place.say("two");
        assert!(place.shows("two"));
        // The end of the program in the middle of it
        let draft = Message::default();
        let branch = to(end, draft);
        assert!(place.tabs.navigate(&mut place.ui, branch));
        let ledger = place.ledger.clone();
        place.close();
        assert_eq!(ledgers(), [ledger]);
    });
}

#[test]
fn a_conversation_that_takes_over_goes_on_with_the_model_and_the_effort_of_now() {
    isolated(|| {
        let mut place = Place::new();
        place.say("one");
        place.turn_effort("max");
        let through = place.end();
        place.turn_effort("low");
        place.ui.domain.model.fixture_running().model = "model-of-now".into();
        place.branch(through, "");
        assert_eq!(place.ui.flash, None);
        assert_eq!(place.ui.domain.model.running().model, "model-of-now");
        assert_eq!(place.runs_at(), ("model-of-now".into(), json!("low")));
        // Another one with the same model has nothing to correct, and the
        // provider's cache stays good.
        let through = place.end();
        place.branch(through, "");
        let own = place.tabs.session().log_reader().replay(through + 1);
        let mut own = own.unwrap().into_iter();
        assert!(!own.any(|e| e.payload["channel"] == MODEL_CHANNEL));

        // Back to the first one, which has seen "low" last.
        place.turn_effort("max");
        let first = place.ledger.clone();
        let branch = place.tabs.ledger.clone();
        place.go_to(&first);
        assert_eq!(place.runs_at(), ("model-of-now".into(), json!("max")));
        place.close();

        // A branch does not hold on to what it was opened with.
        let mut cfg = config();
        cfg.model = "chosen-since".into();
        cfg.system = "You are {model}.".into();
        cfg.thinking = Some(json!("high"));
        let answer = json!({"status": "ok", "text": "answer"});
        cfg.scripted = Some(json!({"script": [answer]}));
        let session = start(&branch, &cfg);
        let mut ui = ui_for(&cfg);
        let tabs = Tabs::interactive(session, cfg, &branch, &mut ui, false);
        let ledger = branch;
        let mut place = Place { tabs, ui, ledger };
        assert_eq!(place.runs_at(), ("chosen-since".into(), json!("high")));
        place.close();
    });
}

#[test]
fn a_branch_that_nobody_got_to_see_is_removed_at_the_end_of_the_program() {
    isolated(|| {
        let mut place = Place::new();
        place.say("one");
        let (through, draft) = (place.end(), said("other"));
        let branch = to(through, draft);
        assert!(place.tabs.navigate(&mut place.ui, branch));
        place.wait_ready();
        assert_eq!(ledgers().len(), 2);
        let ledger = place.ledger.clone();
        place.close();
        assert_eq!(ledgers(), [ledger]);
    });
}

#[test]
fn a_turn_that_is_on_the_ledger_but_not_on_the_screen_yet_keeps_the_conversation() {
    isolated(|| {
        let run = json!({"id": "run", "tool": "Run", "arguments": {"command": "true"}});
        let mut place = Place::with(json!([
            {"status": "ok", "text": "answer"},
            // It is asked about, and nobody answers.
            {"status": "ok", "toolCalls": [run]},
        ]));
        place.say("one");
        let (through, stream) = (place.end(), place.stream());
        let draft = Message::default();
        let branch = to(through, draft);
        assert!(place.tabs.navigate(&mut place.ui, branch));
        place.wait_ready();
        place.tabs.session().send_text("two");
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let reader = place.tabs.session().log_reader();
        let asked = |event: &EventEnvelope| event.event_type == operation_policy::AUTH_REQUESTED;
        while !reader.any(asked).unwrap() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        place.settle();
        assert_eq!(place.stream(), stream);
        let told = place.ui.flash.take().unwrap();
        assert!(told.contains("waits for your answer"), "{told}");
        place.close();
    });
}

#[test]
fn what_is_typed_while_another_conversation_opens_goes_along() {
    isolated(|| {
        let mut place = Place::new();
        place.say("one");
        let through = place.end();
        let documents = place.ledger.join("documents");
        std::fs::create_dir_all(&documents).unwrap();
        std::fs::write(documents.join("a.png"), "picture").unwrap();
        let draft = said("the message");
        let branch = to(through, draft);
        assert!(place.tabs.navigate(&mut place.ui, branch));
        place.ui.documents = Some(documents);
        place.ui.draft.edit().set("typed since");
        let image = json!({"file": "a.png", "mediaType": "image/png", "name": "a"});
        place.ui.draft.compose("typed since", vec![image.clone()]);
        place.settle();
        assert!(place.arrived());
        let input = place.ui.draft.editor().expanded().into_owned();
        assert_eq!(input, "the message\n\ntyped since");
        assert_eq!(place.ui.draft.references(), [image]);
        let there = place.tabs.ledger.join("documents/a.png");
        assert!(there.exists());

        place.close();
    });
}

#[test]
fn what_runs_in_the_other_conversation_is_not_shown_as_running_in_a_branch() {
    isolated(|| {
        let mut place = Place::new();
        place.say("one");
        let past = place.ledger.with_file_name("past.ledger");
        let mut types = core_events::core_event_decls();
        types.extend(operation_policy::manifest().events);
        let mut log = EventLog::open(types, "past", Some(past.clone())).unwrap();
        let mut add = |kind: &str, causes: &[&str], payload: Value| {
            let draft = lattice::EventDraft::new(kind, causes, payload);
            log.append(draft, "past").unwrap()
        };
        add(
            core_events::USER_MESSAGE,
            &[],
            json!({"text": "start them"}),
        );
        for (call, tool, arguments, result) in [
            (
                "run",
                "Run",
                json!({"command": "make", "background": true}),
                json!({"background": true, "job": "run", "pid": 1}),
            ),
            (
                "tick",
                "Schedule",
                json!({"delay_ms": 9, "interval_ms": 9}),
                json!({"timer": 1}),
            ),
        ] {
            let request = json!({"call": call, "tool": tool, "arguments": arguments});
            let started = add(core_events::TOOL_EXEC_STARTED, &[], request);
            let receipt = json!({"call": call, "status": "ok", "result": result});
            add(core_events::TOOL_EXEC_COMPLETED, &[&started.id], receipt);
        }
        // A gate holds its copy of a request, and asks about it.
        let request = json!({"call": "ask", "tool": "Run", "arguments": {}});
        let asked = add(core_events::TOOL_EXEC_STARTED, &[], request.clone());
        let held = add(core_events::TOOL_EXEC_STARTED, &[&asked.id], request);
        let question = json!({"request": held.id, "held": held.id, "tool": "Run",
            "summary": "run it", "grants": []});
        add(operation_policy::AUTH_REQUESTED, &[&held.id], question);
        // The turn is not over: this one has no outcome.
        let open = json!({"call": "wait", "tool": "Run", "arguments": {"command": "sleep 9"}});
        let open = add(core_events::TOOL_EXEC_STARTED, &[], open);
        let through = log.len() as u64;
        drop(log);
        let branch = past.with_file_name("branch.ledger");
        EventLog::fork(&past, through, &branch, "branch").unwrap();

        // The second time it has a saved state of its own.
        for _ in 0..2 {
            place.go_to(&branch);
            assert_eq!(place.ui.flash, None);
            place.tabs.drain(&mut place.ui).unwrap();
            assert!(place.ui.domain.background.rows().is_empty());
            assert!(!place.ui.domain.turns.busy());
            assert_eq!(place.ui.domain.authorizations.next(), None);
            assert!(place.shows("start them") && place.shows("Timer 1 belongs to"));
            let reader = place.tabs.session().log_reader();
            assert!(reader.has_outcome(&open.id).unwrap());
            let own = reader.replay(through + 1).unwrap();
            assert!(!own
                .iter()
                .any(|e| e.event_type == core_events::MODEL_CALL_STARTED));
            let ledger = place.ledger.clone();
            place.go_to(&ledger);
        }
        place.close();
    });
}

#[test]
fn a_message_comes_back_with_its_images_and_can_be_the_first_one() {
    isolated(|| {
        let mut place = Place::new();
        place.say("one");
        let end = place.end();
        let documents = |ledger: &Path| lattice::contracts::document::documents_dir(ledger);
        std::fs::create_dir_all(documents(&place.ledger)).unwrap();
        std::fs::write(documents(&place.ledger).join("a.png"), "picture").unwrap();
        let image = json!({"file": "a.png", "mediaType": "image/png", "bytes": 7, "name": "a"});
        for through in [end, 0] {
            let ledger = place.ledger.clone();
            place.ui.draft.compose("", Vec::new());
            place.go_back(&ledger);
            let draft = Message {
                text: "look at this".into(),
                images: vec![image.clone()],
            };
            let branch = to(through, draft);
            assert!(place.tabs.navigate(&mut place.ui, branch));
            place.settle();
            assert!(place.arrived());
            assert_eq!(place.shows("one"), through > 0);
            let shown = place.ui.draft.editor().text().chars().count();
            assert_eq!(
                shown,
                "look at this".chars().count() + 1,
                "a mark for the image"
            );
            assert_eq!(place.ui.draft.references(), std::slice::from_ref(&image));
            let kept = documents(&place.tabs.ledger).join("a.png");
            assert_eq!(std::fs::read(kept).unwrap(), b"picture");
        }
        // Said before the branch began, so its image is with the other one
        let ledger = place.ledger.clone();
        place.ui.draft.compose("", Vec::new());
        place.go_back(&ledger);
        place.branch(end, "");
        let draft = Message {
            text: String::new(),
            images: vec![image.clone()],
        };
        let through = end - 1;
        let branch = to(through, draft);
        assert!(place.tabs.navigate(&mut place.ui, branch));
        place.settle();
        assert!(place.arrived());
        assert!(documents(&place.tabs.ledger).join("a.png").exists());
        // Without the file, a message that looks complete would not be.
        let ledger = place.ledger.clone();
        place.ui.draft.compose("", Vec::new());
        place.go_back(&ledger);
        std::fs::remove_file(documents(&place.ledger).join("a.png")).unwrap();
        let before = ledgers();
        let draft = Message {
            text: String::new(),
            images: vec![image],
        };
        let branch = to(end, draft);
        assert!(place.tabs.navigate(&mut place.ui, branch));
        place.settle();
        let told = place.ui.flash.take().unwrap();
        assert!(told.contains("cannot take the images along"), "{told}");
        assert_eq!(ledgers(), before);
        place.close();
    });
}

// ── /undo ───────────────────────────────────────────────

use lattice::view::{UndoStage, UndoWay};

impl Place {
    /// A conversation in which two messages changed files and a third did not.
    fn at_work() -> Self {
        std::fs::write("file", "mine").unwrap();
        let mut place = Self::with(json!([
            write("file", "one"),
            says("did one"),
            write("file", "two"),
            write("new", "new"),
            says("did two"),
            says("nothing to do"),
            says("and on"),
            says("and further"),
        ]));
        for text in ["do one", "do two", "say something"] {
            place.say(text);
        }
        place
    }

    fn undo(&mut self) -> &mut Self {
        let session = self.tabs.session();
        crate::terminal_host::run_slash(&mut self.ui, "/undo", Some(session));
        assert_eq!(self.ui.flash, None);
        self.ui.undo.wait();
        self
    }

    /// The keys as the terminal gets them.
    fn press(&mut self, keys: &[KeyCode]) {
        for key in keys {
            let was_choosing = matches!(self.ui.undo.display().stage, UndoStage::Choosing);
            let session = self.tabs.session();
            let key = ratatui::crossterm::event::KeyEvent::from(*key);
            crate::terminal_host::on_key(&mut self.ui, Some(session), key, &Hit::default());
            if let Some(there) = self.ui.navigation.take() {
                self.tabs.navigate(&mut self.ui, there);
            }
            if was_choosing && key.code == KeyCode::Enter {
                self.ui.undo.wait();
            }
        }
    }

    fn control(&mut self, key: char) {
        let session = self.tabs.session();
        let key =
            ratatui::crossterm::event::KeyEvent::new(KeyCode::Char(key), KeyModifiers::CONTROL);
        crate::terminal_host::on_key(&mut self.ui, Some(session), key, &Hit::default());
        if let Some(there) = self.ui.navigation.take() {
            self.tabs.navigate(&mut self.ui, there);
        }
    }

    /// To the conversation that this one goes on from.
    fn back(&mut self) {
        self.control('o');
        self.settle();
    }

    fn types(&mut self, text: &str) {
        for key in text.chars() {
            self.press(&[KeyCode::Char(key)]);
        }
    }

    /// Until what was asked for has happened, whichever way it went.
    fn went(&mut self) {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            // At least once: `say` may already have taken in that the files are
            // back, and only `drain` takes the next step
            self.tabs.drain(&mut self.ui).unwrap();
            if !self.ui.undo.is_working() {
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        self.settle();
    }

    /// Until the files are back, which the screen does not know yet.
    fn wait_files(&self) {
        use lattice::components::file_undo::UNDONE;
        let reader = self.tabs.session().log_reader();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let is_back = || reader.scan_back_types(&[UNDONE], |event, _| Ok(Some(event.seq)));
        while is_back().unwrap().is_none() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Back to the message this many before the last one.
    fn goes_back(&mut self, before: usize, way: UndoWay) {
        self.undo().press(&vec![KeyCode::Down; before]);
        self.press(&[KeyCode::Enter]);
        while self.ui.undo.display().chosen_way() != Some(way) {
            self.press(&[KeyCode::Tab]);
        }
        self.press(&[KeyCode::Char('y')]);
        self.went();
    }

    /// The keys of the panel, on a terminal of this width.
    fn page(&self) -> String {
        let rows = crate::terminal_host::snapshot(&self.ui, 120, 60).rows;
        rows.join("\n")
    }

    /// What the model was told without being asked, in this conversation alone.
    fn notes(&self) -> Vec<Value> {
        let reader = self.tabs.session().log_reader();
        let after = reader.shared().unwrap();
        let events = reader.replay(after + 1).unwrap();
        let notes = events.into_iter().filter(|event| {
            event.event_type == core_events::WAKE && event.payload["source"] == "undo"
        });
        notes.map(|event| event.payload).collect()
    }

    fn wait_notes(&self, count: usize) -> Vec<Value> {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            let notes = self.notes();
            if notes.len() >= count {
                return notes;
            }
            assert!(std::time::Instant::now() < deadline, "{notes:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn write(path: &str, content: &str) -> Value {
    json!({"status": "ok", "toolCalls": [{"id": content, "tool": "Write",
        "arguments": {"path": path, "content": content}}]})
}

fn says(text: &str) -> Value {
    json!({"status": "ok", "text": text})
}

fn now(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// The names of the files that a note says are different.
fn different(note: &Value) -> Vec<String> {
    assert_eq!(note["quiet"], true, "it starts no turn");
    let files = note["body"]["differentFiles"].as_array().unwrap();
    let name = |file: &Value| {
        let name = Path::new(file.as_str().unwrap()).file_name().unwrap();
        name.to_str().unwrap().to_string()
    };
    files.iter().map(name).collect()
}

fn ledger_of(tabs: &Tabs) -> PathBuf {
    tabs.ledger.canonicalize().unwrap()
}

#[test]
fn files_and_conversation_go_back_together_and_the_first_one_can_have_it_all_again() {
    isolated(|| {
        let mut place = Place::at_work();
        let (first, ledger) = (place.stream(), ledger_of(&place.tabs));
        place.goes_back(1, UndoWay::Both);
        assert_ne!(place.stream(), first, "{:?}", place.ui.flash);
        assert_eq!((now("file"), now("new")), (Some("one".into()), None));
        // The page says what became of it, and leads back
        let page = place.page();
        for expected in ["2 files went back.", "new (removed)", "Ctrl-O goes"] {
            assert!(page.contains(expected), "no {expected:?} in {page}");
        }
        assert!(place.arrived());
        assert_eq!(place.ui.draft.editor().text(), "do two");
        assert!(place.shows("did one") && !place.shows("do two"));
        // Everything is as the model knows it, so it hears of nothing
        place.say("something else");
        assert_eq!(place.notes(), Vec::<Value>::new());
        let reader = place.tabs.session().log_reader();
        let calls = reader.scan_back_types(&[core_events::MODEL_CALL_STARTED], |event, _| {
            Ok(Some(event.payload["input"]["parts"].clone()))
        });
        let calls = calls.unwrap().unwrap();
        for part in calls.as_array().unwrap() {
            let event = reader
                .get(part["event"].as_str().unwrap())
                .unwrap()
                .unwrap();
            let text = event.payload.to_string();
            assert!(
                !text.contains("two") && !text.contains("say something"),
                "{text}"
            );
        }

        // The first one has the record of it, and takes it back
        place.undo();
        let from = place.ui.undo.display().from.clone().unwrap();
        assert_eq!(from.canonicalize().unwrap(), ledger);
        place.back();
        assert_eq!(place.stream(), first, "{:?}", place.ui.flash);
        assert!(!place.arrived(), "it is not new");
        assert!(place.shows("say something"));
        place.undo().press(&[KeyCode::Enter]);
        let ways = &place.ui.undo.display().ways;
        assert_eq!(ways, &[UndoWay::Files], "an undo is no message");
        place.press(&[KeyCode::Char('y')]);
        place.went();
        assert_eq!(place.stream(), first);
        assert_eq!(
            (now("file"), now("new")),
            (Some("two".into()), Some("new".into()))
        );
        place.close();
    });
}

#[test]
fn the_conversation_alone_goes_back_and_the_model_is_told_what_is_different() {
    isolated(|| {
        let mut place = Place::at_work();
        let left = place.end();
        place.goes_back(1, UndoWay::Conversation);
        assert!(place.arrived());
        assert_eq!(
            (now("file"), now("new")),
            (Some("two".into()), Some("new".into()))
        );
        assert_eq!(place.ui.draft.editor().text(), "do two");
        let note = &place.wait_notes(1)[0];
        assert_eq!(different(note), ["file", "new"]);
        let expected = "This conversation goes on from an earlier point. After it, 2 files are \
                        different now. That is not undone.";
        assert_eq!(note["summary"], expected);
        assert!(!place.ui.domain.turns.busy());
        for closing in place.tabs.closing.drain(..) {
            closing.join().unwrap();
        }
        let reader = lattice::LogReader::segmented_snapshot(&place.ledger).unwrap();
        let undone = reader.any(|event| event.seq > left && event.event_type.starts_with("file."));
        assert!(!undone.unwrap(), "the first one is as it was");
        place.close();
    });
}

/// Not far enough, so once more. The second conversation shares its beginning
/// with the first one, and came from the one in between.
#[test]
fn going_back_twice_forgets_nothing_and_leads_back_one_by_one() {
    isolated(|| {
        let mut place = Place::at_work();
        let first = ledger_of(&place.tabs);
        place.goes_back(0, UndoWay::Conversation);
        assert!(place.arrived());
        place.ui.draft.edit().set("");
        assert_eq!(
            place.notes(),
            Vec::<Value>::new(),
            "nothing changed since then"
        );
        let second = ledger_of(&place.tabs);
        place.goes_back(0, UndoWay::Conversation);
        assert!(place.arrived());
        place.ui.draft.edit().set("");
        assert_eq!(different(&place.wait_notes(1)[0]), ["file", "new"]);
        let third = ledger_of(&place.tabs);

        // What was told there is not known before it either
        place.undo().press(&[KeyCode::Enter]);
        let page = place.page();
        assert!(
            page.contains("2 files changed in another conversation"),
            "{page}"
        );
        place.press(&[KeyCode::Tab, KeyCode::Char('y')]);
        place.went();
        assert!(place.arrived(), "{:?}", place.ui.flash);
        place.ui.draft.edit().set("");
        assert_eq!(different(&place.wait_notes(1)[0]), ["file", "new"]);

        for expected in [&third, &second, &first] {
            place.undo().back();
            assert_eq!(&ledger_of(&place.tabs), expected, "{:?}", place.ui.flash);
        }
        place.undo();
        assert_eq!(place.ui.undo.display().from, None);
        place.close();
    });
}

/// The files of the branch are different from what the first model knows. What
/// that one did itself it knows, however often the person goes back and forth.
#[test]
fn whoever_goes_back_to_the_first_one_finds_it_told_of_the_other() {
    isolated(|| {
        let mut place = Place::at_work();
        for _ in 0..3 {
            place.goes_back(1, UndoWay::Conversation);
            assert!(place.arrived());
            place.back();
            place.undo().back();
            assert_eq!(place.ui.draft.editor().text(), "");
            assert_eq!(place.notes(), Vec::<Value>::new(), "nothing was done there");
        }
        place.goes_back(1, UndoWay::Conversation);
        assert!(place.arrived());
        assert_eq!(different(&place.wait_notes(1)[0]), ["file", "new"]);
        place.ui.draft.edit().set("");
        // Its script begins anew: it writes "one"
        place.say("go on there");
        assert_eq!(now("file"), Some("one".into()));
        place.undo().back();
        let note = &place.wait_notes(1)[0];
        let summary = note["summary"].as_str().unwrap();
        let expected = "The user was in another conversation";
        assert!(summary.starts_with(expected), "{summary}");
        assert_eq!(different(note), ["file"]);
        place.close();
    });
}

/// It was put there, and nobody has typed it. In the first conversation it was
/// sent long ago.
#[test]
fn the_message_goes_along_only_if_somebody_changed_it() {
    isolated(|| {
        let mut place = Place::at_work();
        place.goes_back(1, UndoWay::Conversation);
        assert_eq!(place.ui.draft.editor().text(), "do two");
        // Not even from a side conversation is it something unsent
        place.ui.panel.close();
        let aside = Navigation::Open(String::new());
        assert!(place.tabs.navigate(&mut place.ui, aside));
        place.settle();
        let first = place.ledger.clone();
        place.go_to(&first);
        assert_eq!(place.ui.draft.editor().text(), "");
        assert!(place.shows("do two"));

        place.goes_back(1, UndoWay::Conversation);
        place.types(" but so");
        assert!(!place.ui.panel.is_visible(), "typing goes on in the input");
        assert_eq!(place.ui.draft.editor().text(), "do two but so");
        place.undo_with_text();
        assert_eq!(place.ui.draft.editor().text(), "do two but so");
        place.close();
    });
}

#[test]
fn typing_goes_on_in_the_input_also_under_a_permission_request() {
    isolated(|| {
        let mut place = Place::at_work();
        place.goes_back(1, UndoWay::Conversation);
        assert!(place.ui.panel.is_visible());
        let question = vec![("question".to_string(), "call".to_string())];
        place.ui.domain.authorizations.restore(question);
        place.types(" but so");
        assert!(!place.ui.panel.is_visible());
        assert_eq!(place.ui.draft.editor().text(), "do two but so");
        place.close();
    });
}

/// One begins to type at once, also while it still opens.
#[test]
fn no_key_is_lost_when_the_other_conversation_opens() {
    isolated(|| {
        let mut place = Place::at_work();
        let first = place.stream();
        place
            .undo()
            .press(&[KeyCode::Down, KeyCode::Enter, KeyCode::Tab]);
        place.press(&[KeyCode::Char('y')]);
        assert!(place.tabs.switching.is_some(), "{:?}", place.ui.flash);
        let told = place.ui.flash.take().unwrap();
        assert!(told.starts_with("Opening the conversation"), "{told}");
        place.types("please keep ");
        // It is not sent into the one that is left
        place.press(&[KeyCode::Enter]);
        let told = place.ui.flash.take().unwrap();
        assert!(told.contains("Another conversation is opening"), "{told}");
        assert_eq!(place.ui.draft.editor().text(), "please keep");
        place.types(" th");
        place.settle();
        assert_ne!(place.stream(), first);
        assert!(place.ui.panel.is_visible());
        place.types("e old names");
        assert_eq!(
            place.ui.draft.editor().text(),
            "do two\n\nplease keep the old names"
        );
        // Somebody typed a part of it, so all of it goes along
        assert_eq!(place.ui.given, None);
        // Pasted text as well
        place.goes_back_with_paste();
        place.close();
    });
}

impl Place {
    /// The way back with something in the input that the person typed.
    fn undo_with_text(&mut self) {
        let first = self.ledger.clone();
        self.go_to(&first);
    }

    fn goes_back_with_paste(&mut self) {
        self.ui
            .undo
            .arrive("/from".into(), None, DoneSince::default());
        self.ui.panel.show(crate::terminal_host::panels::AT_UNDO);
        self.ui.draft.edit().set("");
        crate::terminal_host::absorb_paste(&mut self.ui, "pasted");
        assert!(!self.ui.panel.is_visible());
        assert_eq!(self.ui.draft.editor().text(), "pasted");
    }
}

/// With files, it takes longer. The keys go into the input all the time.
#[test]
fn no_key_is_lost_while_files_go_back_either() {
    isolated(|| {
        let mut place = Place::at_work();
        let first = place.stream();
        place
            .undo()
            .press(&[KeyCode::Down, KeyCode::Enter, KeyCode::Char('y')]);
        for key in "but keep the old names".chars() {
            place.press(&[KeyCode::Char(key)]);
            place.tabs.drain(&mut place.ui).unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        place.went();
        assert_ne!(place.stream(), first, "{:?}", place.ui.flash);
        let text = place.ui.draft.editor().text().to_string();
        assert_eq!(text, "do two\n\nbut keep the old names");
        place.close();
    });
}

/// It is there to be read, and the message is not sent with it.
#[test]
fn the_page_stays_for_whoever_reads_it() {
    isolated(|| {
        let mut place = Place::at_work();
        let keys = [KeyCode::PageDown, KeyCode::PageUp];
        for closes in [KeyCode::Enter, KeyCode::Esc] {
            place.goes_back(0, UndoWay::Conversation);
            place.press(&keys);
            assert!(place.ui.panel.is_visible());
            let end = place.end();
            place.press(&[closes]);
            assert!(!place.ui.panel.is_visible());
            assert_eq!(place.ui.draft.editor().text(), "say something");
            std::thread::sleep(Duration::from_millis(100));
            let reader = place.tabs.session().log_reader();
            let sent = reader
                .any(|event| event.seq > end && event.event_type == core_events::USER_MESSAGE);
            assert!(!sent.unwrap());
            place.ui.draft.edit().set("");
            place.undo().back();
        }
        place.close();
    });
}

/// Typed right after Ctrl-O, it is for the first conversation alone. If that
/// does not open, the message is in the input again.
#[test]
fn what_nobody_typed_stays_behind_at_once() {
    isolated(|| {
        let mut place = Place::at_work();
        let first = place.stream();
        place.goes_back(1, UndoWay::Conversation);
        place.control('o');
        assert_eq!(place.ui.draft.editor().text(), "");
        place.types("in another way");
        place.settle();
        assert_eq!(place.stream(), first);
        assert_eq!(place.ui.draft.editor().text(), "in another way");
        place.ui.draft.edit().set("");

        place.goes_back(1, UndoWay::Conversation);
        let second = place.stream();
        let nowhere = place.ledger.with_file_name("nowhere.ledger");
        assert!(place
            .tabs
            .navigate(&mut place.ui, Navigation::Main(nowhere)));
        place.settle();
        assert_eq!(place.stream(), second);
        assert_eq!(place.ui.draft.editor().text(), "do two");
        assert!(super::is_as_given(&place.ui));
        // Another image with the same words is something that somebody chose
        let image = |file: &str| json!({"file": file, "mediaType": "image/png", "name": "a"});
        place.ui.draft.compose("look", vec![image("a.png")]);
        let text = place.ui.draft.editor().text().to_string();
        place.ui.given = Some((text, vec![image("a.png")]));
        assert!(super::is_as_given(&place.ui));
        place.ui.draft.compose("look", vec![image("b.png")]);
        assert!(!super::is_as_given(&place.ui));

        // Nor does it come back over what was typed in the meantime
        place.ui.draft.compose("do two", Vec::new());
        place.ui.given = Some(("do two".into(), Vec::new()));
        let nowhere = place.ledger.with_file_name("nowhere.ledger");
        assert!(place
            .tabs
            .navigate(&mut place.ui, Navigation::Main(nowhere)));
        place.types("typed since");
        place.settle();
        assert_eq!(place.stream(), second);
        assert_eq!(place.ui.draft.editor().text(), "typed since");
        place.close();
    });
}

/// It would stay hidden, with everything that is said in it.
#[test]
fn a_conversation_that_cannot_be_shown_later_is_not_entered() {
    use std::os::unix::fs::PermissionsExt;
    isolated(|| {
        let mut place = Place::at_work();
        let first = place.stream();
        place
            .undo()
            .press(&[KeyCode::Down, KeyCode::Enter, KeyCode::Tab]);
        place.press(&[KeyCode::Char('y')]);
        place.wait_ready();
        let made = ledgers().pop().unwrap();
        assert_ne!(made, place.ledger);
        let mode = |mode| {
            let mode = std::fs::Permissions::from_mode(mode);
            std::fs::set_permissions(&made, mode).unwrap();
        };
        mode(0o555);
        place.settle();
        mode(0o755);
        assert_eq!(place.stream(), first);
        assert!(place.ui.flash.is_some());
        place.close();
    });
}

/// Looking into another tab is nothing that holds it up.
#[test]
fn a_tab_can_be_changed_while_the_other_conversation_opens() {
    isolated(|| {
        let mut place = Place::at_work();
        let first = place.stream();
        assert!(place
            .tabs
            .navigate(&mut place.ui, Navigation::Open(String::new())));
        place.settle();
        assert!(place.tabs.navigate(&mut place.ui, Navigation::Parent));
        place
            .undo()
            .press(&[KeyCode::Down, KeyCode::Enter, KeyCode::Char('y')]);
        // Before the files are back, even: they are the main one's business
        assert!(place.tabs.navigate(&mut place.ui, Navigation::Next));
        assert_eq!(place.tabs.active, 1);
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while place.stream() == first || place.tabs.active == 1 {
            assert!(std::time::Instant::now() < deadline, "{:?}", place.ui.flash);
            let told = place.ui.flash.as_deref();
            assert!(
                told.is_none_or(|told| told.starts_with("Opening")),
                "{told:?}"
            );
            place.tabs.drain(&mut place.ui).unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(place.arrived());
        assert_eq!(now("file"), Some("one".into()));
        place.close();
    });
}

/// Something was sent and done before the other one was there.
#[test]
fn a_turn_that_came_and_went_meanwhile_is_not_left_behind() {
    isolated(|| {
        let mut place = Place::at_work();
        let first = place.stream();
        place
            .undo()
            .press(&[KeyCode::Down, KeyCode::Enter, KeyCode::Tab]);
        place.press(&[KeyCode::Char('y')]);
        assert!(place.tabs.switching.is_some());
        place.say("a timer, say");
        place.settle();
        let told = place.ui.flash.take().unwrap();
        assert!(
            told.contains("Something else was done in this one"),
            "{told}"
        );
        assert_eq!(place.stream(), first);
        place.close();
    });
}

/// The page was agreed to before that, and what came then is not on it.
#[test]
fn a_turn_while_files_go_back_is_not_left_behind_either() {
    isolated(|| {
        // The files can be back before the turn begins, too
        for files_first in [false, true] {
            let mut place = Place::at_work();
            let first = place.stream();
            place
                .undo()
                .press(&[KeyCode::Down, KeyCode::Enter, KeyCode::Char('y')]);
            assert!(place.ui.undo.is_working());
            if files_first {
                place.wait_files();
            }
            place.say("a timer, say");
            place.went();
            let told = place.ui.flash.clone().unwrap();
            assert!(told.starts_with("The files went back, but"), "{told}");
            assert!(
                told.contains("Something else was done in this one"),
                "{told}"
            );
            assert_eq!(place.stream(), first);
            // The next turn takes the line away, but not what is in the conversation
            place.say("the timer again");
            assert_eq!(place.ui.flash, None);
            assert!(place.shows("You are still in the same conversation."));
            let ledger = place.ledger.clone();
            place.close();
            lattice::EventLog::remove(&ledger).unwrap();
        }
    });
}

/// The folder for new conversations cannot be written any more.
#[test]
fn if_the_other_one_cannot_be_made_the_files_are_told_of() {
    use std::os::unix::fs::PermissionsExt;
    isolated(|| {
        let mut place = Place::at_work();
        let first = place.stream();
        let folder = lattice::ledgers::dir(&startup::home());
        let mode = |mode| {
            let mode = std::fs::Permissions::from_mode(mode);
            std::fs::set_permissions(&folder, mode).unwrap();
        };
        place.undo().press(&[KeyCode::Down, KeyCode::Enter]);
        std::fs::remove_file("new").unwrap();
        std::fs::write("new", "theirs").unwrap();
        mode(0o555);
        place.press(&[KeyCode::Char('y')]);
        // One types already, and each key takes a line away
        while place.ui.undo.is_working() || place.tabs.switching.is_some() {
            place.tabs.drain(&mut place.ui).unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
        mode(0o755);
        let told = place.ui.flash.take().unwrap();
        let expected = "The files went back, except for 1, but the conversation did not: ";
        assert!(told.starts_with(expected), "{told}");
        place.types("typed");
        assert_eq!(place.ui.flash, None);
        assert!(place.shows("You are still in the same conversation."));
        assert_eq!(now("file"), Some("one".into()));
        assert_eq!(place.stream(), first);
        place.close();
    });
}

#[test]
fn before_the_first_message_there_is_an_empty_conversation() {
    isolated(|| {
        let mut place = Place::at_work();
        let first = ledger_of(&place.tabs);
        place.goes_back(2, UndoWay::Both);
        assert!(place.arrived(), "{:?}", place.ui.flash);
        assert_eq!((now("file"), now("new")), (Some("mine".into()), None));
        assert_eq!(place.ui.draft.editor().text(), "do one");
        assert!(!place.shows("did one"));
        place.ui.draft.edit().set("");
        // It shares nothing, and still came from somewhere
        place.undo();
        let from = place.ui.undo.display().from.clone().unwrap();
        assert_eq!(from.canonicalize().unwrap(), first);
        let page = place.page();
        assert!(page.contains("You have not said anything yet.") && page.contains("Ctrl-O opens"));
        place.press(&[KeyCode::Esc]);
        place.say("from the start");
        assert!(place.shows("from the start"));
        place.close();
    });
}

/// Somebody changes one between the page and the yes.
#[test]
fn a_file_that_stayed_is_told_to_the_person_and_to_the_model() {
    isolated(|| {
        let mut place = Place::at_work();
        place.undo().press(&[KeyCode::Down, KeyCode::Enter]);
        std::fs::write("file", "theirs").unwrap();
        place.press(&[KeyCode::Char('y')]);
        place.went();
        assert_eq!((now("file"), now("new")), (Some("theirs".into()), None));
        let page = place.page();
        for expected in [
            "1 file went back.",
            "1 file stayed",
            "somebody else changed it",
        ] {
            assert!(page.contains(expected), "no {expected:?} in {page}");
        }
        assert!(place.arrived());
        assert_eq!(different(&place.wait_notes(1)[0]), ["file"]);
        place.close();
    });
}

/// One can send a message while a command runs. What it did then is not undone
/// either.
#[test]
fn a_command_that_ran_when_the_message_was_sent_is_named() {
    isolated(|| {
        let run = |id: &str, command: &str| {
            json!({"status": "ok", "toolCalls": [{"id": id, "tool": "Run",
                "arguments": {"command": command}}]})
        };
        let mut place = Place::with(json!([
            run("0", "echo before"),
            says("ran"),
            run(
                "1",
                "while [ ! -e go ]; do sleep 0.05; done; echo pushed > pushed"
            ),
            run("2", "echo after"),
            says("done"),
        ]));
        place.tabs.session().set_permission(true).unwrap();
        place.say("first");
        place.ui.domain.turns.activate();
        place.tabs.session().send_text("run it");
        let reader = place.tabs.session().log_reader();
        let started = || {
            let kind = lattice::components::shell_tools::COMMAND_STARTED;
            let events = reader.replay(1).unwrap();
            events
                .iter()
                .filter(|event| event.event_type == kind)
                .count()
        };
        while started() < 2 {
            std::thread::sleep(Duration::from_millis(5));
        }
        place.tabs.session().send_text("meanwhile");
        std::fs::write("go", "").unwrap();
        finish(place.tabs.session(), &mut place.ui);
        while place.ui.domain.turns.busy() {
            finish(place.tabs.session(), &mut place.ui);
        }
        place.ui.domain.turns.quiescent(0);
        assert!(Path::new("pushed").exists());
        place.undo().press(&[KeyCode::Enter]);
        let page = place.page();
        assert!(page.contains("2 commands ran since then"), "{page}");
        assert!(
            page.contains("echo pushed") && page.contains("echo after"),
            "{page}"
        );
        assert!(!page.contains("echo before"), "{page}");
        // The one that ran already comes first
        assert!(page.find("echo pushed") < page.find("echo after"), "{page}");
        place.press(&[KeyCode::Char('y')]);
        place.went();
        assert!(place.arrived(), "{:?}", place.ui.flash);
        let note = &place.wait_notes(1)[0];
        assert_eq!(note["body"]["commands"].as_array().unwrap().len(), 2);
        place.close();
    });
}

#[test]
fn what_cannot_be_left_goes_back_in_nothing() {
    isolated(|| {
        let mut place = Place::at_work();
        let aside = Navigation::Open(String::new());
        assert!(place.tabs.navigate(&mut place.ui, aside));
        place.settle();
        assert!(place.tabs.navigate(&mut place.ui, Navigation::Parent));
        let first = place.stream();
        // An image that is not there any more, and text in another tab
        place.undo().press(&[KeyCode::Down, KeyCode::Enter]);
        let lost = json!({"file": "lost.png", "mediaType": "image/png", "bytes": 1, "name": "l"});
        place.ui.undo.with_image(lost);
        let refused = |place: &mut Place, why: &str| {
            place.press(&[KeyCode::Char('y')]);
            let told = place.ui.flash.take().unwrap();
            assert!(told.contains(why), "{told}");
            assert!(matches!(
                place.ui.undo.display().stage,
                UndoStage::Confirming(_)
            ));
            assert_eq!(now("file"), Some("two".into()));
        };
        refused(&mut place, "image of the message is not there");
        place.tabs.seats[1]
            .ui
            .as_mut()
            .unwrap()
            .draft
            .edit()
            .set("not sent");
        refused(&mut place, "it has text that you have not sent");
        // Only the files do not need it
        place.press(&[KeyCode::BackTab, KeyCode::Char('y')]);
        place.went();
        assert_eq!(place.stream(), first);
        assert_eq!(now("file"), Some("one".into()));
        place.close();
    });
}

#[test]
fn in_a_side_conversation_only_files_go_back() {
    isolated(|| {
        std::fs::write("file", "mine").unwrap();
        let mut place = Place::with(json!([write("file", "aside"), says("done")]));
        place.say("main");
        std::fs::write("file", "mine").unwrap();
        assert!(place
            .tabs
            .navigate(&mut place.ui, Navigation::Open("aside".into())));
        place.settle_with_turn();
        assert_eq!(now("file"), Some("aside".into()));
        place.undo().press(&[KeyCode::Enter]);
        assert_eq!(place.ui.undo.display().from, None);
        assert_eq!(place.ui.undo.display().ways, [UndoWay::Files]);
        let page = place.page();
        assert!(
            page.contains("In a side conversation only files can go back."),
            "{page}"
        );
        place.press(&[KeyCode::Char('y')]);
        place.went();
        assert_eq!(now("file"), Some("mine".into()));
        assert_eq!(place.tabs.active, 1);
        place.close();
    });
}

/// The files go back, and then the other conversation does not come about.
#[test]
fn if_only_the_files_went_back_it_says_so() {
    isolated(|| {
        let expected = "The files went back, but the conversation did not: ";
        // Something begins before it is asked for, or while it opens
        for while_it_opens in [false, true] {
            std::fs::remove_file("new").ok();
            let mut place = Place::at_work();
            let first = place.stream();
            let keys = [KeyCode::Down, KeyCode::Enter, KeyCode::Char('y')];
            place.undo().press(&keys);
            assert!(place.ui.undo.is_working());
            while place.ui.undo.is_working() {
                let session = place.tabs.session();
                crate::terminal_host::drain_render(&mut place.ui, session).unwrap();
                std::thread::sleep(Duration::from_millis(5));
            }
            if while_it_opens {
                place.tabs.drain(&mut place.ui).unwrap();
                assert!(place.tabs.switching.is_some());
                // Meanwhile nothing else goes back, and the tabs say what opens
                crate::terminal_host::run_slash(&mut place.ui, "/undo", Some(place.tabs.session()));
                let told = place.ui.flash.take().unwrap();
                assert!(told.contains("another conversation is opening"), "{told}");
                assert_eq!(place.ui.tabs.last().unwrap().name, place.ui.tabs[0].name);
                place.wait_ready();
            }
            // Something was sent. What still comes from before does not end it
            place.ui.domain.turns.submitted_input();
            place.settle();
            place.tabs.drain(&mut place.ui).unwrap();
            let told = place.ui.flash.take().unwrap();
            assert!(
                told.starts_with(expected) && told.contains("still at work"),
                "{told}"
            );
            assert_eq!(now("file"), Some("one".into()));
            assert_eq!(place.stream(), first);
            // It is not tried again later, and nothing is left of it
            place.ui.domain.turns.seed_busy(false);
            place.tabs.drain(&mut place.ui).unwrap();
            assert!(place.tabs.switching.is_none());
            for closing in place.tabs.closing.drain(..) {
                closing.join().unwrap();
            }
            assert_eq!(ledgers(), [place.ledger.clone()]);
            let ledger = place.ledger.clone();
            place.close();
            lattice::EventLog::remove(&ledger).unwrap();
        }
    });
}

/// Nobody has seen it, so nobody should land in it.
#[test]
fn a_conversation_that_was_only_being_made_is_not_the_newest_one() {
    isolated(|| {
        let mut place = Place::new();
        place.say("one");
        let through = place.end();
        let there = to(through, said("again"));
        assert!(place.tabs.navigate(&mut place.ui, there));
        place.wait_ready();
        let made = ledgers();
        assert_eq!(made.len(), 2);
        // As if Lattice ended now
        use crate::cli::Resume;
        let latest = || {
            startup::ledger_for(&startup::home(), Resume::Latest)
                .unwrap()
                .0
        };
        assert_eq!(latest(), place.ledger);
        place.settle();
        assert!(place.arrived());
        assert_eq!(latest(), made[1]);
        place.close();
    });
}

/// A message can be sent while a turn runs. What ends before it then ends in
/// the middle of that turn.
#[test]
fn a_message_that_was_sent_during_a_turn_can_be_gone_back_to() {
    isolated(|| {
        let mut place = Place::at_work();
        let reader = place.tabs.session().log_reader();
        let kinds = [
            core_events::MODEL_CALL_STARTED,
            core_events::TOOL_EXEC_STARTED,
            core_events::TOOL_EXEC_COMPLETED,
            core_events::MODEL_CALL_COMPLETED,
        ];
        let first = place.ledger.clone();
        for kind in kinds {
            let events = reader.replay(1).unwrap();
            let at = events.iter().find(|event| event.event_type == kind);
            place.go_back(&first);
            place.ui.draft.edit().set("");
            place.branch(at.unwrap().seq, "again");
            assert_eq!(place.ui.flash, None, "{kind}");
            assert!(!place.ui.domain.turns.busy(), "{kind}");
            assert!(occupied(&place.ui).is_none(), "{kind}");
            assert!(!place.shows("did one"), "{kind}");
            place.say("go on");
            assert!(
                place.shows("did one"),
                "{kind}: it answers from the start of its script"
            );
        }
        place.close();
    });
}
