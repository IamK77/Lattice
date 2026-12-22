use super::*;
use crate::{EventDraft, EventLog};
use serde_json::{json, Value};

fn ledger() -> EventLog {
    EventLog::in_memory(ce::core_event_decls(), "requests")
}

fn add(log: &mut EventLog, kind: &str, payload: Value) -> String {
    let draft = EventDraft::new(kind, &[], payload);
    log.append(draft, "ui").unwrap().id
}

fn ask(log: &mut EventLog, started: &str) -> String {
    let request = json!({"channel": MOVE_CHANNEL, "started": started});
    add(log, ce::EXTERNAL_INPUT, request)
}

#[test]
fn a_failed_look_is_repeated_and_forgets_nothing() {
    let mut log = ledger();
    let controllers = ["ui".to_string()];
    let mut requests = Requests::new("ev_run", 0, &controllers);
    let asked = ask(&mut log, "ev_run");
    let unreadable = || Err(io::Error::other("unreadable"));
    assert_eq!(requests.settle(1, unreadable()), None);
    assert_eq!(requests.settle(1, unreadable()), None);
    let reader = log.reader();
    assert_eq!(requests.look(&reader), Some(Asked::Move(asked)));
    // Once it could be read, it is not looked at again.
    assert_eq!(requests.look(&reader), None);
}

#[test]
fn a_stop_counts_more_than_a_move_that_came_first() {
    let mut log = ledger();
    let controllers = ["ui".to_string()];
    let mut requests = Requests::new("ev_run", 0, &controllers);
    ask(&mut log, "ev_other");
    // The outcome of one call is not a stop for the others.
    let outcome = json!({"by": "user", "call": "other"});
    add(&mut log, ce::INTERRUPTED, outcome);
    assert_eq!(requests.look(&log.reader()), None);
    ask(&mut log, "ev_run");
    add(&mut log, ce::INTERRUPTED, json!({"by": "user"}));
    assert_eq!(requests.look(&log.reader()), Some(Asked::Stop));
}
