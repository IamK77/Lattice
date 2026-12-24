//! The running-status rows and the keys that act on them, driven through the
//! host's own key route, fold and frame.
use super::*;
use crate::terminal_host::tabs::{Navigation, Tabs};
use crate::terminal_host::test_support::isolated;
use crate::terminal_host::{
    absorb_paste, attach_bytes, drawn, fold_render, on_key, panel_tabs, panels, session_build,
    snapshot, FrameSnapshot, Hit, PANELS,
};
use lattice::components::shell_tools::{self, COMMAND_STARTED, MOVE_CHANNEL};
use lattice::components::{context_gate, operation_policy, silent_ui, subagent};
use lattice::core_events as ce;
use lattice::preset::PresetConfig;
use lattice::view::EffortView;
use lattice::{
    AssemblyManifest, ComponentInstance, EventDraft, EventLog, Factory, Kernel, KernelOptions,
    RenderEvent, Wire,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write;
use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(10);

/// When every command of a [`Screen`] started, and the time it is there.
const START: &str = "2026-12-22T08:00:00.000Z";
const NOW: &str = "2026-12-22T08:00:08.500Z";

/// A screen fed from a ledger, and a session that takes what it asks for.
struct Screen {
    log: EventLog,
    ui: Ui,
    session: Session,
}

impl Screen {
    fn new() -> Self {
        let mut types = ce::core_event_decls();
        types.extend(shell_tools::manifest().events);
        types.extend(operation_policy::manifest().events);
        types.extend(context_gate::manifest().events);
        types.extend(subagent::manifest().events);
        let mut log = EventLog::in_memory(types, "screen");
        let opened = json!({"lattice": "0", "started": "now", "instances": {}});
        let opened = EventDraft::new(ce::STREAM_OPENED, &[], opened);
        log.append(opened, "core").unwrap();
        let mut ui = Ui::replayed(&[]);
        ui.replay_prefix(&log.reader(), 1).unwrap();
        ui.domain.commands.clock = lattice::timestamp::parse_millis(NOW);
        let mut screen = Self {
            log,
            ui,
            session: session(),
        };
        screen.add(ce::USER_MESSAGE, &[], json!({"text": "go"}));
        screen.ui.draft.edit().set("half a thought");
        screen.ui.draft.edit().word_left();
        screen
    }

    fn add(&mut self, kind: &str, causes: &[&str], payload: Value) -> String {
        let draft = EventDraft::new(kind, causes, payload);
        let mut event = self.log.append(draft, "shell").unwrap();
        event.time = START.to_string();
        let id = event.id.clone();
        fold_render(&mut self.ui, RenderEvent::Appended(Box::new(event))).unwrap();
        id
    }

    /// The shell says that this runs. Returns the request it runs for.
    fn run(&mut self, command: &str) -> String {
        let arguments = json!({"command": command});
        let request = json!({"call": command, "tool": "Run", "arguments": arguments});
        let started = self.add(ce::TOOL_EXEC_STARTED, &[], request);
        let payload = json!({
            "call": command, "pid": 1, "commandPreview": command, "background": false,
        });
        self.add(COMMAND_STARTED, &[&started], payload);
        started
    }

    /// A call that waits for an expert, which may have to wait for others first.
    fn send(&mut self, job: u64, expert: &str, task: &str, began: bool) -> String {
        let arguments = json!({"expert": expert, "prompt": task});
        let request = json!({"call": task, "tool": subagent::ASK, "arguments": arguments});
        let started = self.add(ce::TOOL_EXEC_STARTED, &[], request);
        let request = json!({
            "job": job, "expert": expert, "prompt": task, "background": false, "call": task,
        });
        self.add(subagent::STREAM_REQUESTED, &[&started], request);
        if began {
            self.begin(job, &started);
        }
        started
    }

    fn begin(&mut self, job: u64, started: &str) {
        let payload = json!({"job": job, "stream": "st_1", "ledger": null});
        self.add(subagent::STREAM_BEGAN, &[started], payload);
    }

    fn complete(&mut self, command: &str, started: &str, status: &str, result: Value) {
        let payload = json!({"call": command, "status": status, "result": result});
        self.add(ce::TOOL_EXEC_COMPLETED, &[started], payload);
    }

    fn moved(&mut self, command: &str, started: &str) {
        let result = json!({"background": true, "job": command, "pid": 1});
        self.complete(command, started, "ok", result);
    }

    fn press(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        let key = KeyEvent::new(code, modifiers);
        let hit = drawn(&self.ui, 60, 24);
        assert!(!on_key(&mut self.ui, Some(&self.session), key, &hit));
    }

    fn bar(&self) -> String {
        self.frame(60).rows.last().unwrap().trim().to_string()
    }

    fn ctrl_b(&mut self) {
        self.press(KeyCode::Char('b'), KeyModifiers::CONTROL);
    }

    fn frame(&self, width: u16) -> FrameSnapshot {
        snapshot(&self.ui, width, 24)
    }

    /// The running-status rows: below the transcript, down to the next gap.
    fn status(&self, width: u16) -> Vec<String> {
        let frame = self.frame(width);
        let below = &frame.rows[frame.transcript.bottom() as usize..];
        let rows = below.iter().map(|row| row.trim_end().to_string());
        rows.skip(1)
            .take_while(|row| !row.is_empty() && !row.starts_with('─'))
            .collect()
    }

    /// The draft is what it was, and so is the cursor in it.
    fn assert_draft_kept(&self) {
        assert_eq!(self.ui.draft.editor().text(), "half a thought");
        assert_eq!(self.ui.draft.editor().cursor(), "half a ".len());
    }

    /// What this screen sent, once the session is closed.
    fn sent(self) -> Vec<EventEnvelope> {
        let log = self.session.finish_shutdown().unwrap().log;
        let events = log.replay(1).unwrap().into_iter();
        events.filter(|e| e.source == "ui").collect()
    }

    /// The commands among that which it asked to move.
    fn asked(self) -> Vec<String> {
        let sent = self.sent().into_iter();
        let moves = sent.filter(|e| e.payload["channel"] == MOVE_CHANNEL);
        moves
            .map(|e| e.payload["started"].as_str().unwrap().to_string())
            .collect()
    }
}

/// Only what a request to move a command goes through.
fn session() -> Session {
    Session::spawn("ui", |_| {
        let mut factories: HashMap<String, Factory> = HashMap::new();
        factories.insert(
            silent_ui::NAME.into(),
            Box::new(|_| Box::new(silent_ui::SilentUi::new(Default::default()))),
        );
        factories.insert(
            shell_tools::NAME.into(),
            Box::new(|c| Box::new(shell_tools::ShellTools::from_config(c))),
        );
        let instance = |name: &str| ComponentInstance::new(name, None);
        let assembly = AssemblyManifest {
            instances: [
                ("ui".into(), instance(silent_ui::NAME)),
                ("shell".into(), instance(shell_tools::NAME)),
            ]
            .into(),
            wires: vec![Wire::new("ui.answer", "shell.answer")],
        };
        let mut shell = shell_tools::manifest();
        shell.tools.clear(); // nobody here asks for one
        let registry = [
            (silent_ui::NAME.into(), silent_ui::manifest()),
            (shell_tools::NAME.into(), shell),
        ];
        let options = KernelOptions::default();
        Kernel::start(&assembly, &registry.into(), &mut factories, options)
    })
    .unwrap()
}

#[test]
fn one_command_is_shown_with_its_time_and_moved_at_once() {
    let mut screen = Screen::new();
    let command = format!("cargo test --lib -- {}", "a_long_filter ".repeat(8));
    let started = screen.run(&command);
    for width in [60, 100] {
        let [head, summary, hint] = &screen.status(width)[..] else {
            panic!("{:#?}", screen.frame(width).rows);
        };
        assert!(head.ends_with("Running · 8s"), "{head}");
        assert!(summary.starts_with("   cargo test --lib -- a_long_filter"));
        assert!(summary.ends_with('…'), "{summary}");
        assert_eq!(hint, "   Ctrl+B Move to background");
    }
    screen.ctrl_b();
    assert_eq!(screen.status(60)[2], "   Moving to background…");
    assert!(screen.ui.flash.is_none(), "nothing has been confirmed yet");
    screen.ctrl_b();
    screen.assert_draft_kept();

    screen.moved(&command, &started);
    assert!(!screen.status(60)[0].contains("Running"));
    let frame = screen.frame(60);
    let said = frame.row_of("Moved to background · job ").unwrap();
    let job = frame.rows[said].trim().rsplit(' ').next().unwrap();
    let background = screen.ui.domain.background.rows();
    assert_eq!(background.len(), 1);
    assert_eq!(background[0].reference.as_ref().unwrap().alias, job);
    assert!(frame.rows[said + 1].contains("cargo test --lib"));
    screen.assert_draft_kept();
    // Nothing is left to act on, and the job in the background is no target.
    screen.ctrl_b();
    screen.assert_draft_kept();
    assert_eq!(screen.asked(), [started]);
}

/// No command runs, so the expert is all that the key can mean.
#[test]
fn one_expert_is_shown_with_its_task_and_moved_at_once() {
    let mut screen = Screen::new();
    let task = "Find where the lexer\n handles escapes, and say which are missing";
    let started = screen.send(7, "explorer", task, false);
    let status = screen.status(60);
    assert!(status[0].ends_with("Queued · 8s"), "{status:?}");
    assert!(
        status[1].starts_with("   explorer · Find where the lexer handles"),
        "{status:?}"
    );
    assert_eq!(status[2], "   Ctrl+B Move to background");
    screen.begin(7, &started);
    assert!(screen.status(60)[0].ends_with("Running · 8s"));
    screen.ctrl_b();
    assert_eq!(screen.status(60)[2], "   Moving to background…");
    let moved = screen.add(subagent::STREAM_MOVED, &[&started], json!({"job": 7}));
    let receipt = json!({"job": 7, "background": true, "movedBy": moved});
    screen.complete(task, &started, "ok", receipt);
    assert!(screen.ui.commands().is_empty());
    let background = screen.ui.domain.background.rows();
    assert_eq!(background.len(), 1);
    let job = &background[0].reference.as_ref().unwrap().alias;
    let told = format!("Moved to background · job {job}\nexplorer · Find where the lexer");
    let flash = screen.ui.flash.clone().unwrap();
    assert!(flash.starts_with(&told), "{flash}");
    screen.assert_draft_kept();
    assert_eq!(screen.asked(), [started]);
}

#[test]
fn an_expert_that_is_done_first_says_so_and_leaves_nothing_behind() {
    let mut screen = Screen::new();
    let started = screen.send(1, "explorer", "look", true);
    screen.ctrl_b();
    let answer = json!({"job": 1, "text": "found it", "stream": "st_1", "ledger": null});
    screen.complete("look", &started, "ok", answer);
    let told = "Already finished\nexplorer · look";
    assert_eq!(screen.ui.flash.as_deref(), Some(told));
    assert!(screen.ui.domain.background.rows().is_empty());
}

#[test]
fn an_expert_stopped_after_the_key_says_so() {
    let mut screen = Screen::new();
    let started = screen.send(1, "explorer", "look", true);
    screen.ctrl_b();
    screen.complete(
        "look",
        &started,
        "cancelled",
        json!({"job": 1, "text": null}),
    );
    let told = "Already stopped\nexplorer · look";
    assert_eq!(screen.ui.flash.as_deref(), Some(told));
    assert!(screen.ui.commands().is_empty());
    assert!(screen.ui.domain.background.rows().is_empty());
}

#[test]
fn commands_and_experts_are_chosen_from_one_list() {
    let mut screen = Screen::new();
    screen.run("make");
    screen.send(1, "explorer", "look", true);
    let head = |screen: &Screen| screen.status(60)[0].clone();
    assert!(head(&screen).ends_with("Running 1 command and 1 expert"));
    let second = screen.send(2, "project:reviewer", "judge", false);
    assert!(head(&screen).ends_with("Running 1 command and 1 expert, 1 queued"));
    let rows = [
        "   make · 8s",
        "   explorer · look · 8s",
        "   project:reviewer · judge · queued 8s",
        "   Ctrl+B Move to background",
    ];
    assert_eq!(screen.status(60)[1..], rows);
    screen.ctrl_b();
    screen.press(KeyCode::Down, KeyModifiers::NONE);
    screen.press(KeyCode::Down, KeyModifiers::NONE);
    let selected = " ▸ project:reviewer · judge · queued 8s";
    assert_eq!(screen.status(60)[3], selected);
    screen.press(KeyCode::Enter, KeyModifiers::NONE);
    let rows = screen.status(60);
    assert_eq!(
        rows[3],
        "   project:reviewer · judge · Moving to background…"
    );
    assert_eq!(screen.asked(), [second]);

    // A command is never what is queued.
    let mut screen = Screen::new();
    screen.run("make");
    screen.send(1, "explorer", "look", false);
    assert!(head(&screen).ends_with("Running 1 command, 1 expert queued"));

    // Several experts and no command, with all of them waiting at first.
    let mut screen = Screen::new();
    let tasks = ["a", "b", "c"].map(|task| screen.send(1, "explorer", task, false));
    assert!(head(&screen).ends_with(" 3 experts queued"));
    screen.begin(1, &tasks[0]);
    assert!(head(&screen).ends_with("Running 1 expert, 2 queued"));
    for task in &tasks[1..] {
        screen.begin(1, task);
    }
    assert!(head(&screen).ends_with("Running 3 experts"));
}

#[test]
fn a_compaction_asked_for_meanwhile_leaves_the_commands_and_their_key() {
    let mut screen = Screen::new();
    let first = screen.run("first");
    let request = json!({
        "model": "condenser", "purpose": context_gate::CONDENSE_PURPOSE,
        "input": {"parts": [], "fingerprint": "sha256:fixture"},
    });
    let call = screen.add(ce::MODEL_CALL_STARTED, &[], request);
    let status = screen.status(60);
    assert!(
        status[0].ends_with("Running, compacting · 8s"),
        "{status:?}"
    );
    let hint = "   Ctrl+B Move to background";
    assert_eq!(status[1..], ["   first", hint]);
    screen.run("second");
    let status = screen.status(60);
    assert!(status[0].ends_with("Running 2 commands, compacting"));
    assert_eq!(status[3], hint);

    let cancelled = json!({"status": "cancelled"});
    screen.add(ce::MODEL_CALL_COMPLETED, &[&call], cancelled);
    assert!(screen.status(60)[0].ends_with("Running 2 commands"));
    // The key still moves what runs.
    screen.ctrl_b();
    screen.press(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(screen.asked(), [first]);
}

#[test]
fn escape_does_not_stop_a_command_while_the_bar_offers_something_else() {
    let mut screen = Screen::new();
    for _ in 0..12 {
        screen.add(ce::USER_MESSAGE, &[], json!({"text": "a line of history"}));
    }
    screen.run("make");
    assert!(screen.ui.busy());

    // Reading further up.
    screen.press(KeyCode::PageUp, KeyModifiers::NONE);
    assert!(screen.bar().contains("Esc to bottom"), "{}", screen.bar());
    screen.press(KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(screen.ui.browsing.offset(), 0);
    // Choosing a command from the list.
    screen.ui.draft.edit().set("/");
    assert!(screen.bar().contains("Esc cancel"), "{}", screen.bar());
    screen.press(KeyCode::Esc, KeyModifiers::NONE);
    screen.ui.draft.edit().clear();

    // Scrolled back down by hand, there is no bottom left to go to.
    screen.press(KeyCode::PageUp, KeyModifiers::NONE);
    screen.press(KeyCode::PageDown, KeyModifiers::NONE);
    assert!(screen.ui.browsing.offset() > 0);
    assert!(
        screen.bar().starts_with("Esc interrupt"),
        "{}",
        screen.bar()
    );
    screen.press(KeyCode::Esc, KeyModifiers::NONE);
    let sent = screen.sent();
    assert_eq!(sent.len(), 1, "{sent:#?}");
    assert_eq!(sent[0].event_type, ce::INTERRUPTED);
}

#[test]
fn a_command_that_ended_first_says_so() {
    for (status, result, told) in [
        ("ok", json!({"exit_code": 0}), "Already finished"),
        ("cancelled", json!("stopped"), "Already stopped"),
    ] {
        let mut screen = Screen::new();
        let started = screen.run("make");
        screen.ctrl_b();
        screen.complete("make", &started, status, result);
        let flash = screen.ui.flash.clone().unwrap();
        assert_eq!(flash, format!("{told}\nmake"));
        assert!(!screen.status(60)[0].contains("Running"));
        assert!(screen.ui.domain.background.rows().is_empty());
    }
    // Nobody asked, so there is nothing to say.
    let mut screen = Screen::new();
    let started = screen.run("make");
    screen.complete("make", &started, "ok", json!({"exit_code": 0}));
    assert!(screen.ui.flash.is_none());
}

#[test]
fn several_commands_are_chosen_from_by_command_and_not_by_row() {
    let mut screen = Screen::new();
    let [first, _, third] = ["one", "two", "three"].map(|name| screen.run(name));
    let rows = [
        "   one · 8s",
        "   two · 8s",
        "   three · 8s",
        "   Ctrl+B Move to background",
    ];
    assert!(screen.status(60)[0].ends_with("Running 3 commands"));
    assert_eq!(screen.status(60)[1..], rows);
    screen.ctrl_b();
    assert!(screen
        .frame(60)
        .has(&LIST_KEYS.join(crate::terminal_host::key_help::JOIN)));
    assert_eq!(screen.status(60)[1], " ▸ one · 8s");
    screen.press(KeyCode::Down, KeyModifiers::NONE);
    screen.press(KeyCode::Down, KeyModifiers::NONE);
    screen.press(KeyCode::Down, KeyModifiers::NONE);
    // The rows shift under the selection, and it stays on its command.
    screen.complete("one", &first, "ok", json!({"exit_code": 0}));
    assert_eq!(screen.status(60)[1..], ["   two · 8s", " ▸ three · 8s"]);
    // Keys for the draft do nothing while the list is open.
    for code in [KeyCode::Char('x'), KeyCode::Backspace, KeyCode::Tab] {
        screen.press(code, KeyModifiers::NONE);
    }
    screen.press(KeyCode::Char('u'), KeyModifiers::CONTROL);
    screen.ctrl_b();
    screen.press(KeyCode::Enter, KeyModifiers::NONE);
    screen.assert_draft_kept();
    let rows = screen.status(60);
    assert_eq!(rows[1], "   two · 8s");
    assert_eq!(rows[2], "   three · Moving to background…");
    assert_eq!(rows[3], "   Ctrl+B Move to background");
    assert_eq!(screen.asked(), [third]);
}

#[test]
fn leaving_the_list_and_choosing_what_has_ended_move_nothing() {
    let mut screen = Screen::new();
    let [first, second, _] = ["one", "two", "three"].map(|name| screen.run(name));
    screen.ctrl_b();
    screen.press(KeyCode::Esc, KeyModifiers::NONE);
    assert!(screen.ui.command_choice().is_none());
    assert_eq!(screen.status(60).len(), 5);
    screen.ctrl_b();
    screen.press(KeyCode::Down, KeyModifiers::NONE);
    screen.complete("two", &second, "ok", json!({"exit_code": 0}));
    screen.press(KeyCode::Enter, KeyModifiers::NONE);
    let told = "That has already ended";
    assert_eq!(screen.ui.flash.as_deref(), Some(told));
    assert!(screen.ui.command_choice().is_none());
    // Up from a command that ended starts at the last one.
    screen.ctrl_b();
    screen.complete("one", &first, "ok", json!({"exit_code": 0}));
    screen.press(KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(screen.status(60)[1], " ▸ three");
    screen.assert_draft_kept();
    assert!(screen.asked().is_empty());
}

/// The person is about to press Enter or Esc for the list when the last command
/// ends and closes it. That key must not reach the draft or the turn.
#[test]
fn a_key_meant_for_a_list_that_just_closed_goes_nowhere() {
    let told = "Those have already ended";
    for key in [KeyCode::Enter, KeyCode::Esc] {
        let mut screen = Screen::new();
        let commands = ["one", "two"].map(|name| (name, screen.run(name)));
        screen.ctrl_b();
        for (name, started) in &commands {
            screen.complete(name, started, "ok", json!({"exit_code": 0}));
        }
        assert!(screen.ui.command_choice().is_none());
        assert!(screen.ui.busy(), "so Esc would interrupt");
        screen.press(key, KeyModifiers::NONE);
        assert_eq!(screen.ui.flash.as_deref(), Some(told));
        screen.assert_draft_kept();
        // Only that one. The next Enter is for the draft again.
        screen.press(KeyCode::Enter, KeyModifiers::NONE);
        let sent = screen.sent();
        assert_eq!(sent.len(), 1, "{sent:#?}");
        assert_eq!(sent[0].payload["text"], "half a thought");
    }
    // Any other key does what it does, and then so does Enter.
    let mut screen = Screen::new();
    let commands = ["one", "two"].map(|name| (name, screen.run(name)));
    screen.ctrl_b();
    for (name, started) in &commands {
        screen.complete(name, started, "ok", json!({"exit_code": 0}));
    }
    screen.press(KeyCode::Char('n'), KeyModifiers::NONE);
    screen.press(KeyCode::Enter, KeyModifiers::NONE);
    let sent = screen.sent();
    assert_eq!(sent.len(), 1, "{sent:#?}");
    assert_eq!(sent[0].payload["text"], "half a nthought");
    // The conversation may end under the list as well.
    let mut screen = Screen::new();
    screen.run("one");
    screen.run("two");
    screen.ctrl_b();
    let failed = RenderEvent::LedgerFailed("disk full".into());
    fold_render(&mut screen.ui, failed).unwrap();
    screen.press(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(screen.ui.flash.as_deref(), Some(told));
    screen.assert_draft_kept();
    assert!(screen.sent().is_empty());
}

/// Whatever Enter would move can be seen, down to a terminal with one row to
/// spare, with a draft of several lines and with lines waiting to be read.
#[test]
fn the_selected_command_is_on_screen_at_any_height() {
    let mut screen = Screen::new();
    screen.ui.tabs = [("1:main", true), ("2:btw 1", false)]
        .map(|(name, current)| lattice::view::Tab {
            name: name.into(),
            state: lattice::view::TabState::Working,
            current,
        })
        .into();
    for name in 1..=8 {
        screen.run(&format!("job-{name}"));
    }
    screen.ctrl_b();
    for name in 1..=8 {
        for (draft, rows) in [("one line", 1), ("a\nb\nc\nd", 4)] {
            screen.ui.draft.edit().set(draft);
            // The tabs, the box around the draft, the keys, and one more.
            for height in rows + 5..=30 {
                let frame = snapshot(&screen.ui, 60, height);
                let selected = format!(" ▸ job-{name} ");
                assert!(frame.has(&selected), "{height}: {:#?}", frame.rows);
                assert!(
                    frame.has(&LIST_KEYS.join(crate::terminal_host::key_help::JOIN)),
                    "{height}: {:#?}",
                    frame.rows
                );
                assert!(frame.has("❯ "), "{height}: {:#?}", frame.rows);
            }
        }
        screen.press(KeyCode::Down, KeyModifiers::NONE);
    }
    // Without the list, what runs and the key go last.
    screen.press(KeyCode::Esc, KeyModifiers::NONE);
    screen.ui.draft.edit().set("one line");
    let frame = snapshot(&screen.ui, 60, 11);
    assert!(frame.has("Running 8 commands"), "{:#?}", frame.rows);
    assert!(frame.has("Ctrl+B Move to background"), "{:#?}", frame.rows);
}

/// Nine rows cannot be shown, and the one selected always is.
#[test]
fn a_long_list_follows_the_selection() {
    let mut screen = Screen::new();
    for name in 1..=9 {
        screen.run(&format!("job-{name}"));
    }
    assert_eq!(screen.status(60)[3], "   job-3 · 8s  (+6)");
    screen.ctrl_b();
    for name in 1..=9 {
        let selected = format!(" ▸ job-{name} · 8s");
        let rows = screen.status(60);
        assert!(
            rows.iter().any(|row| row.starts_with(&selected)),
            "{rows:#?}"
        );
        screen.press(KeyCode::Down, KeyModifiers::NONE);
    }
    for size in [(20, 5), (30, 9), (60, 12), (120, 40)] {
        snapshot(&screen.ui, size.0, size.1);
    }
}

/// In every panel and form the key is what it is everywhere, and never a `b`.
#[test]
fn the_key_is_never_typed_into_a_panel_or_form() {
    type Open = Box<dyn Fn(&mut Ui)>;
    type Named = (&'static str, fn(&mut Ui));
    let mut modes: Vec<(String, Open)> = Vec::new();
    for panel in 0..PANELS.len() {
        for tab in 0..panel_tabs(panel).len() {
            let open: Open = Box::new(move |ui| ui.panel.show((panel, tab)));
            modes.push((format!("panel {panel}.{tab}"), open));
        }
    }
    let named: [Named; 6] = [
        ("no mode", |_| {}),
        ("model form", |ui| ui.controls.open_form()),
        ("model picker", |ui| ui.controls.seed_picker(0)),
        ("deletion", |ui| ui.controls.ask_delete("kept".into())),
        ("dial", |ui| ui.controls.open_dial(&EffortView::default())),
        ("expert form", |ui| {
            ui.panel.show(panels::AT_EXPERTS);
            assert!(ui.experts.key(KeyCode::Char('n')));
            assert!(ui.experts.key(KeyCode::Tab));
        }),
    ];
    modes.extend(named.map(|(name, open)| (name.to_string(), Box::new(open) as Open)));
    let state = |ui: &Ui| {
        let form = ui.controls.form().map(|form| form.values.clone());
        let experts = panels::experts::lines(ui, 80);
        let experts: Vec<_> = experts.iter().map(ToString::to_string).collect();
        let modes = (ui.controls.dial(), ui.controls.picker(), ui.panel.active());
        let deletion = ui.controls.deletion().map(str::to_string);
        (form, experts, modes, deletion, ui.flash.clone())
    };
    for (name, open) in modes {
        // Nothing runs: the key does nothing at all.
        let mut screen = Screen::new();
        open(&mut screen.ui);
        let before = state(&screen.ui);
        screen.ctrl_b();
        assert_eq!(state(&screen.ui), before, "{name}");
        // One runs: it moves, and the panel or form is as it was.
        let started = screen.run("make");
        screen.ctrl_b();
        assert_eq!(state(&screen.ui), before, "{name}");
        // Several run: the list takes the keys, and gives them back.
        screen.moved("make", &started);
        screen.ui.flash = None;
        let two = ["two", "three"].map(|name| screen.run(name));
        screen.ctrl_b();
        screen.press(KeyCode::Down, KeyModifiers::NONE);
        screen.press(KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(state(&screen.ui), before, "{name}");
        screen.assert_draft_kept();
        assert_eq!(screen.asked(), [started, two[1].clone()], "{name}");
    }
}

/// Answering a card in between shows that the person has moved on from the list.
#[test]
fn a_card_after_a_closed_list_ends_the_wait_for_its_key() {
    let mut screen = Screen::new();
    let commands = ["one", "two"].map(|name| (name, screen.run(name)));
    screen.ctrl_b();
    for (name, started) in &commands {
        screen.complete(name, started, "ok", json!({"exit_code": 0}));
    }
    let request = json!({"call": "ask", "tool": "Run", "arguments": {"command": "ask"}});
    let held = screen.add(ce::TOOL_EXEC_STARTED, &[], request);
    let question = json!({
        "request": held, "held": held, "tool": "Run", "summary": "ask", "grants": [],
    });
    screen.add(operation_policy::AUTH_REQUESTED, &[&held], question);
    assert!(screen.ui.pending_auth().is_some());
    screen.press(KeyCode::Up, KeyModifiers::NONE);
    screen.complete("ask", &held, "error", json!("refused"));
    assert!(screen.ui.pending_auth().is_none());
    screen.ui.domain.authorizations.settle();
    screen.press(KeyCode::Enter, KeyModifiers::NONE);
    let sent = screen.sent();
    assert!(
        sent.iter().any(|e| e.payload["text"] == "half a thought"),
        "{sent:#?}"
    );
}

#[test]
fn an_authorization_card_keeps_the_keyboard_and_the_hint_goes() {
    let mut screen = Screen::new();
    screen.run("one");
    screen.run("two");
    screen.ctrl_b();
    let held = json!({"call": "ask", "tool": "Run", "arguments": {}});
    let held = screen.add(ce::TOOL_EXEC_STARTED, &[], held);
    let question = json!({
        "request": held, "held": held, "tool": "Run", "summary": "danger", "grants": [],
    });
    screen.add(operation_policy::AUTH_REQUESTED, &[&held], question);
    assert!(screen.ui.pending_auth().is_some());
    let rows = screen.status(100);
    assert_eq!(
        rows[1..],
        ["   one · 8s", "   two · 8s"],
        "no hint, no list"
    );
    screen.ctrl_b();
    screen.press(KeyCode::Char('b'), KeyModifiers::NONE);
    assert!(screen.ui.pending_auth().is_some(), "not answered");
    screen.assert_draft_kept();
    assert!(screen.asked().is_empty());
}

#[test]
fn a_folded_paste_an_attachment_and_an_open_menu_survive_the_key() {
    let mut screen = Screen::new();
    let started = screen.run("make");
    screen.ui.draft.edit().clear();
    let pasted = "a line\n".repeat(40);
    absorb_paste(&mut screen.ui, &pasted);
    screen.press(KeyCode::Char('!'), KeyModifiers::NONE);
    let documents = tempfile::tempdir().unwrap();
    screen.ui.documents = Some(documents.path().to_path_buf());
    attach_bytes(&mut screen.ui, b"picture", "png", "image/png", "picture");
    let attached = screen.ui.draft.references().to_vec();
    assert_eq!(attached.len(), 1);
    let shown = screen.ui.draft.editor().shown().into_owned();
    assert!(shown.contains("40 lines"), "{shown}");
    screen.ctrl_b();
    screen.moved("make", &started);
    assert_eq!(screen.ui.draft.editor().shown(), shown);
    assert!(screen.ui.draft.editor().expanded().starts_with(&pasted));
    assert_eq!(screen.ui.draft.editor().images().len(), 1);
    assert_eq!(screen.ui.draft.references(), attached);
    // The menu under a half-typed command, with its second row selected.
    screen.ui.draft.edit().set("/");
    screen.ui.draft.next_hint(3);
    screen.run("two");
    screen.ctrl_b();
    assert_eq!(screen.ui.draft.editor().text(), "/");
    assert_eq!(screen.ui.draft.selected(), 1);
}

#[test]
fn nothing_runs_in_a_conversation_that_is_replayed_reopened_or_over() {
    let mut screen = Screen::new();
    screen.run("cut off");
    let events = screen.log.replay(1).unwrap();
    // Reopened by a later process, told live and read back.
    let resumed = json!({"lattice": "0", "resumed": "now", "fromSeq": 1, "instances": {}});
    let resumed = EventDraft::new(ce::STREAM_RESUMED, &[], resumed);
    let resumed = screen.log.append(resumed, "core").unwrap();
    let mut read_back = Ui::replayed(&[]);
    let end = screen.log.len() as u64;
    read_back.replay_prefix(&screen.log.reader(), end).unwrap();
    assert!(read_back.commands().is_empty());
    let whole: Vec<_> = events.into_iter().chain([resumed]).collect();
    assert!(Ui::replayed(&whole).commands().is_empty());
    // The ledger failed: no outcome will ever come.
    assert_eq!(screen.ui.commands().len(), 1);
    let failed = RenderEvent::LedgerFailed("disk full".into());
    fold_render(&mut screen.ui, failed).unwrap();
    assert!(screen.ui.commands().is_empty());
}

/// A command that waits until the test lets it go on, in the whole program:
/// the standard assembly, its gates, and the tabs around the conversation.
#[test]
fn a_move_outlasts_a_change_of_tabs_and_is_told_where_it_was_asked() {
    isolated(|| {
        let directory = tempfile::tempdir().unwrap();
        let hold = directory.path().join("hold");
        let made = std::process::Command::new("mkfifo").arg(&hold).status();
        assert!(made.unwrap().success());
        let mut both = std::fs::OpenOptions::new();
        let mut go = both.read(true).write(true).open(&hold).unwrap();
        let command = format!("read -r line < '{}'; echo \"$line\"", hold.display());
        let script = json!({"script": [
            {"status": "ok", "toolCalls": [
                {"id": "work", "tool": "Run", "arguments": {"command": command}}]},
            {"status": "ok", "text": "went on"},
            {"status": "ok", "text": "saw it finish"},
        ]});
        let cfg = PresetConfig {
            adapter: "scripted".into(),
            model: "scripted".into(),
            base_url: String::new(),
            key_env: String::new(),
            workspace: Some(directory.path().display().to_string()),
            context_window: 64_000,
            usage_input_field: "input_tokens".into(),
            profile: None,
            entry_id: None,
            catalog_problems: Vec::new(),
            system: "test".into(),
            scripted: Some(script),
            thinking: None,
            overlay: None,
            assembly: None,
            mcp: None,
        };
        let ledger = directory.path().join("main.jsonl");
        let (path, build) = (ledger.clone(), cfg.clone());
        let main = Session::spawn("ui", move |tx| session_build::build(tx, &build, path)).unwrap();
        let mut ui = Ui::replayed(&[]);
        *ui.domain.model.fixture_running() = lattice::preset::running_entry(&cfg);
        let reader = main.log_reader();
        ui.replay_prefix(&reader, reader.snapshot_end()).unwrap();
        let mut tabs = Tabs::interactive(&main, cfg, &ledger, &mut ui, false);
        main.set_permission(true).unwrap();
        ui.draft.edit().set("run it");
        press(&mut ui, tabs.session(), KeyCode::Enter, KeyModifiers::NONE);
        drain_until(&mut tabs, &mut ui, |ui| ui.commands().len() == 1);
        ui.draft.edit().set("kept");
        press(
            &mut ui,
            tabs.session(),
            KeyCode::Char('b'),
            KeyModifiers::CONTROL,
        );
        // Before the outcome is taken in, look elsewhere.
        assert!(ui.commands()[0].moving);
        assert!(tabs.navigate(&mut ui, Navigation::Open(String::new())));
        tabs.wait_startups(&mut ui).unwrap();
        let side = tabs.session().log_reader().stream().to_string();
        assert_ne!(side, main.log_reader().stream(), "{:?}", ui.flash);
        let receipt = |e: &EventEnvelope| e.payload["result"]["background"] == true;
        let deadline = Instant::now() + PATIENCE;
        while !main.log_reader().any(receipt).unwrap() {
            assert!(Instant::now() < deadline, "the command was moved");
            std::thread::yield_now();
        }
        tabs.drain(&mut ui).unwrap();
        assert!(ui.flash.is_none(), "{:?}", ui.flash);
        assert!(ui.commands().is_empty() && ui.draft.editor().text().is_empty());
        assert!(ui.background()[0].label.starts_with("tab 1 · read -r"));
        assert!(snapshot(&ui, 160, 30).has("1 background"));

        assert!(tabs.navigate(&mut ui, Navigation::Select(1)));
        drain_until(&mut tabs, &mut ui, |ui| ui.flash.is_some());
        let told = ui.flash.clone().unwrap();
        assert!(told.starts_with("Moved to background · job "), "{told}");
        assert_eq!(ui.draft.editor().text(), "kept");
        assert_eq!(ui.background().len(), 1);
        assert!(tabs.navigate(&mut ui, Navigation::Select(2)));
        go.write_all(b"done\n").unwrap();
        drain_until(&mut tabs, &mut ui, |ui| ui.background().is_empty());
        tabs.release_sessions().finish();
        drop(tabs);
        main.shutdown();
    });
}

fn press(ui: &mut Ui, session: &Session, code: KeyCode, modifiers: KeyModifiers) {
    let key = KeyEvent::new(code, modifiers);
    assert!(!on_key(ui, Some(session), key, &Hit::default()));
}

fn drain_until(tabs: &mut Tabs, ui: &mut Ui, like: impl Fn(&Ui) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !like(ui) {
        assert!(
            Instant::now() < deadline,
            "{:#?}",
            snapshot(ui, 100, 30).rows
        );
        tabs.drain(ui).unwrap();
        std::thread::yield_now();
    }
}
