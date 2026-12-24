use super::*;
use crate::components::{shell_tools, subagent};
use crate::{EventDraft, EventLog};
use serde_json::{json, Value};

struct Ledger {
    log: EventLog,
    commands: Commands,
    settled: Vec<(String, Ending)>,
}

impl Ledger {
    fn new() -> Self {
        let mut types = ce::core_event_decls();
        types.extend(shell_tools::manifest().events);
        types.extend(subagent::manifest().events);
        Self {
            log: EventLog::in_memory(types, "commands"),
            commands: Commands::default(),
            settled: Vec::new(),
        }
    }

    fn add(&mut self, kind: &str, causes: &[&str], payload: Value) -> String {
        let draft = EventDraft::new(kind, causes, payload);
        let event = self.log.append(draft, "shell").unwrap();
        for (command, ending) in self.commands.observe(&event) {
            self.settled.push((command.summary, ending));
        }
        event.id
    }

    /// A request the shell received, and the fact that its process runs.
    fn run(&mut self, command: &str, background: bool) -> String {
        let request = json!({"call": command, "tool": "Run", "arguments": {}});
        let started = self.add(ce::TOOL_EXEC_STARTED, &[], request);
        let payload = json!({
            "call": command, "pid": 1, "commandPreview": command, "background": background,
        });
        self.add(COMMAND_STARTED, &[&started], payload);
        started
    }

    /// A call that sends an expert, and what the component makes of it.
    fn send(&mut self, expert: &str, prompt: &str, background: bool) -> String {
        let request = json!({"call": prompt, "tool": subagent::ASK, "arguments": {}});
        let started = self.add(ce::TOOL_EXEC_STARTED, &[], request);
        let payload = json!({
            "job": 1, "expert": expert, "prompt": prompt, "background": background,
            "call": prompt,
        });
        self.add(STREAM_REQUESTED, &[&started], payload);
        started
    }

    fn begin(&mut self, started: &str) {
        let payload = json!({"job": 1, "stream": "st_1", "ledger": null});
        self.add(STREAM_BEGAN, &[started], payload);
    }

    fn complete(&mut self, started: &str, payload: Value) {
        self.add(ce::TOOL_EXEC_COMPLETED, &[started], payload);
    }

    /// What is listed, which must be the same however it was learned.
    fn waiting(&self) -> Vec<String> {
        let names = |commands: &Commands| -> Vec<String> {
            let names = commands.waiting().iter().map(|c| c.summary.clone());
            names.collect()
        };
        let recovered = Commands::recover(&self.log.reader(), self.log.len() as u64).unwrap();
        assert_eq!(names(&recovered), names(&self.commands));
        names(&self.commands)
    }
}

#[test]
fn a_command_is_listed_only_while_its_process_is_waited_for() {
    let mut ledger = Ledger::new();
    let request = json!({"call": "held", "tool": "Run", "arguments": {}});
    let original = ledger.add(ce::TOOL_EXEC_STARTED, &[], request.clone());
    ledger.add(ce::TOOL_EXEC_STARTED, &[&original], request);
    assert!(
        ledger.waiting().is_empty(),
        "a gate may still be holding it"
    );
    ledger.run("server", true);
    assert!(
        ledger.waiting().is_empty(),
        "the agent does not wait for it"
    );
    let one = ledger.run("cargo  test\n --lib", false);
    let two = ledger.run("npm test", false);
    assert_eq!(ledger.waiting(), ["cargo test --lib", "npm test"]);
    ledger.complete(&one, json!({"status": "ok", "result": {"exit_code": 1}}));
    assert_eq!(ledger.waiting(), ["npm test"]);
    ledger.complete(&two, json!({"status": "cancelled", "result": "stopped"}));
    assert!(ledger.waiting().is_empty());
    let settled = [
        ("cargo test --lib".to_string(), Ending::Finished),
        ("npm test".to_string(), Ending::Stopped),
    ];
    assert_eq!(ledger.settled, settled);
}

/// The cards of a turn are in the order the model asked. Workers start their
/// processes in any order, and a gate may let a later request through first.
#[test]
fn commands_are_listed_in_the_order_of_their_calls() {
    let mut ledger = Ledger::new();
    let ask = |ledger: &mut Ledger, call: &str| {
        let request = json!({"call": call, "tool": "Run", "arguments": {}});
        ledger.add(ce::TOOL_EXEC_STARTED, &[], request)
    };
    let start = |ledger: &mut Ledger, call: &str, original: &str| {
        let request = json!({"call": call, "tool": "Run", "arguments": {}});
        let copy = ledger.add(ce::TOOL_EXEC_STARTED, &[original], request);
        let payload = json!({
            "call": call, "pid": 1, "commandPreview": call, "background": false,
        });
        ledger.add(COMMAND_STARTED, &[&copy], payload);
        copy
    };
    let asked = ["a", "b", "c"].map(|call| ask(&mut ledger, call));
    start(&mut ledger, "c", &asked[2]);
    let first = start(&mut ledger, "a", &asked[0]);
    assert_eq!(ledger.waiting(), ["a", "c"]);
    start(&mut ledger, "b", &asked[1]);
    assert_eq!(ledger.waiting(), ["a", "b", "c"]);
    // A provider may use an identifier again. That is another call.
    let done = json!({"call": "a", "status": "ok", "result": {}});
    ledger.complete(&first, done);
    let again = ask(&mut ledger, "a");
    start(&mut ledger, "a", &again);
    assert_eq!(ledger.waiting(), ["b", "c", "a"]);
}

#[test]
fn a_move_stays_open_until_the_outcome_of_that_very_command() {
    let mut ledger = Ledger::new();
    let one = ledger.run("one", false);
    ledger.run("two", false);
    for target in [one.as_str(), one.as_str(), "ev_1_unknown"] {
        let request = json!({"channel": MOVE_CHANNEL, "started": target});
        ledger.add(ce::EXTERNAL_INPUT, &[], request);
    }
    let moving = |ledger: &Ledger| -> Vec<bool> {
        let commands = ledger.commands.waiting().iter();
        commands.map(|command| command.moving).collect()
    };
    assert_eq!(moving(&ledger), [true, false]);
    ledger.complete(
        &one,
        json!({"status": "ok", "result": {"background": true}}),
    );
    assert_eq!(ledger.settled, [("one".to_string(), Ending::Background)]);
    assert_eq!(moving(&ledger), [false]);
    // A request that comes too late has nothing to act on.
    let late = json!({"channel": MOVE_CHANNEL, "started": one});
    ledger.add(ce::EXTERNAL_INPUT, &[], late);
    assert_eq!(moving(&ledger), [false]);
    assert_eq!(ledger.settled.len(), 1);
}

#[test]
fn nothing_from_an_earlier_process_is_shown_as_running() {
    let mut ledger = Ledger::new();
    ledger.run("cut off", false);
    assert_eq!(ledger.waiting(), ["cut off"]);
    let resumed = json!({"lattice": "0", "resumed": "now", "fromSeq": 1, "instances": {}});
    ledger.add(ce::STREAM_RESUMED, &[], resumed);
    assert!(ledger.waiting().is_empty());
    ledger.run("new", false);
    assert_eq!(ledger.waiting(), ["new"]);
}

#[test]
fn a_shell_that_dies_leaves_an_unknown_ending() {
    let mut ledger = Ledger::new();
    let started = ledger.run("orphan", false);
    let draft = EventDraft::new(ce::INTERRUPTED, &[&started], json!({"by": "crash"}));
    let event = ledger.log.append(draft, "core").unwrap();
    let settled = ledger.commands.observe(&event);
    assert_eq!(settled.len(), 1);
    assert_eq!(settled[0].1, Ending::Unknown);
    assert!(ledger.waiting().is_empty());
}

#[test]
fn an_expert_is_listed_from_the_moment_it_is_sent_until_its_call_ends() {
    let mut ledger = Ledger::new();
    ledger.send("explorer", "for later", true);
    assert!(ledger.waiting().is_empty(), "nobody waits for it");
    let one = ledger.send("project:reviewer", "Check the\n  parser", false);
    ledger.run("cargo test", false);
    let two = ledger.send("explorer", "Find the lexer", false);
    let listed = [
        "project:reviewer · Check the parser",
        "cargo test",
        "explorer · Find the lexer",
    ];
    assert_eq!(ledger.waiting(), listed);
    let kinds = |ledger: &Ledger| -> Vec<Kind> {
        let end = ledger.log.len() as u64;
        let recovered = Commands::recover(&ledger.log.reader(), end).unwrap();
        assert_eq!(recovered.waiting(), ledger.commands.waiting());
        recovered.waiting().iter().map(|it| it.kind).collect()
    };
    let (queued, began) = (Kind::Expert { began: false }, Kind::Expert { began: true });
    assert_eq!(kinds(&ledger), [queued, Kind::Command, queued]);
    // The numbers of jobs are the host's own; the call says which one began.
    ledger.begin(&two);
    assert_eq!(kinds(&ledger), [queued, Kind::Command, began]);
    // The answer of an expert has its number as well, and is no receipt.
    let answer = json!({"job": 1, "text": "background: true", "stream": "st_1"});
    ledger.complete(&two, json!({"status": "ok", "result": answer}));
    assert_eq!(ledger.waiting(), listed[..2]);
    let error = json!({
        "code": "expert.host_failed", "message": "no", "blame": "environment",
        "retryable": false, "transient": false,
    });
    ledger.complete(&one, json!({"status": "error", "error": error}));
    assert_eq!(ledger.waiting(), listed[1..2]);
    let settled = [listed[2], listed[0]].map(|it| (it.to_string(), Ending::Finished));
    assert_eq!(ledger.settled, settled);
}

#[test]
fn an_expert_moves_like_a_command() {
    let mut ledger = Ledger::new();
    let started = ledger.send("explorer", "Find the lexer", false);
    let request = json!({"channel": MOVE_CHANNEL, "started": started});
    let asked = ledger.add(ce::EXTERNAL_INPUT, &[], request);
    assert!(ledger.commands.waiting()[0].moving);
    let receipt = json!({"job": 1, "background": true, "movedBy": asked});
    ledger.complete(&started, json!({"status": "ok", "result": receipt}));
    let summary = "explorer · Find the lexer".to_string();
    assert_eq!(ledger.settled, [(summary, Ending::Background)]);
    // It may have been waiting for others until now.
    ledger.begin(&started);
    assert!(ledger.waiting().is_empty());
}

#[test]
fn a_long_task_is_not_kept_whole() {
    let mut ledger = Ledger::new();
    ledger.send("explorer", &"很长的任务 ".repeat(10_000), false);
    let summary = ledger.waiting().remove(0);
    assert!(summary.starts_with("explorer · 很长的任务 很长的任务"));
    assert!(summary.chars().count() < 500, "{}", summary.len());
}

#[test]
fn a_task_shows_as_words_only() {
    let mut ledger = Ledger::new();
    ledger.send("explorer", "look\u{1b}[2J\rat\u{7}this", false);
    ledger.send("explorer", " \n\t", false);
    assert_eq!(
        ledger.waiting(),
        ["explorer · look [2J at this", "explorer"]
    );
}
