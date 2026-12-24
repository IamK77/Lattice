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

    /// Until the other conversation is open, without taking it.
    fn wait_ready(&self) {
        while !self.tabs.workers.iter().all(|worker| worker.is_finished()) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn branch(&mut self, through: u64, draft: &str) {
        let draft = said(draft);
        let branch = Navigation::Branch { through, draft };
        assert!(
            self.tabs.navigate(&mut self.ui, branch),
            "{:?}",
            self.ui.flash
        );
        self.settle();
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
        place.settle();
        finish(place.tabs.session(), &mut place.ui);
        place.ui.domain.turns.quiescent(0);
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
            let branch = Navigation::Branch { through, draft };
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
        let branch = Navigation::Branch {
            through: end,
            draft,
        };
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
        let branch = Navigation::Branch {
            through: end,
            draft,
        };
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
        let branch = Navigation::Branch { through, draft };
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
        let branch = Navigation::Branch { through, draft };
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
        let branch = Navigation::Branch { through, draft };
        assert!(place.tabs.navigate(&mut place.ui, branch));
        place.ui.documents = Some(documents);
        place.ui.draft.edit().set("typed since");
        let image = json!({"file": "a.png", "mediaType": "image/png", "name": "a"});
        place.ui.draft.compose("typed since", vec![image.clone()]);
        place.settle();
        assert_eq!(place.ui.flash, None);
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
            let branch = Navigation::Branch { through, draft };
            assert!(place.tabs.navigate(&mut place.ui, branch));
            place.settle();
            assert_eq!(place.ui.flash, None);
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
        let branch = Navigation::Branch { through, draft };
        assert!(place.tabs.navigate(&mut place.ui, branch));
        place.settle();
        assert_eq!(place.ui.flash, None);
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
        let branch = Navigation::Branch {
            through: end,
            draft,
        };
        assert!(place.tabs.navigate(&mut place.ui, branch));
        place.settle();
        let told = place.ui.flash.take().unwrap();
        assert!(told.contains("cannot take the images along"), "{told}");
        assert_eq!(ledgers(), before);
        place.close();
    });
}
