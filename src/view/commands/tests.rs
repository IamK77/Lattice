use super::*;
use crate::components::shell_tools;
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
