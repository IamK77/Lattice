use super::*;
use crate::{EventDraft, EventLog};
use serde_json::{json, Value};

fn declarations() -> Vec<crate::EventTypeDecl> {
    // Imported histories can contain older, schema-less payloads. Exercise the
    // same permissive display behavior as ingest, not today's admission rules.
    ce::core_event_decls()
        .into_iter()
        .map(|mut declaration| {
            declaration.schema = None;
            declaration
        })
        .collect()
}

fn append(log: &mut EventLog, kind: &str, payload: Value) -> EventEnvelope {
    log.append(EventDraft::new(kind, &[], payload), "fixture")
        .unwrap()
}

fn start(call: Value, tool: &str) -> Value {
    json!({"call":call,"tool":tool,"arguments":{"command":"fixture"}})
}

fn wake(call: &str, body: Value) -> Value {
    let mut body = body;
    body["job"] = json!(call);
    json!({"source":format!("background:{call}"),"summary":"receipt","body":body})
}

#[test]
fn permission_success_is_audited_not_transcribed_and_v2_projection_is_discarded() {
    use crate::components::interface_permissions as ip;
    let temp = tempfile::tempdir().unwrap();
    let mut types = declarations();
    types.extend(ip::manifest().events.into_iter().map(|mut event| {
        event.decision = false;
        event.schema = None;
        event
    }));
    let mut log = EventLog::open_segmented(
        types,
        "permission",
        temp.path().join("permission.ledger"),
        4096,
    )
    .unwrap();
    append(&mut log, ce::USER_MESSAGE, json!({"text":"hello"}));
    for enabled in [true, false] {
        append(
            &mut log,
            ip::STATE,
            json!({"accepted":true,"interface":"own","action":"set",
            "interfaces":{"own":{"owner":"ui","open":true,"enabled":enabled}}}),
        );
    }
    append(
        &mut log,
        ip::STATE,
        json!({"accepted":false,"interface":"own","error":"closed"}),
    );
    let reader = log.reader();
    let end = reader.snapshot_end();
    reader
        .save_checkpoint(CONSUMER, 2, end, &State::default())
        .unwrap();
    let history = History::recover(reader.clone(), end).unwrap();
    assert_eq!(history.len(), 2);
    assert!(
        matches!(history.get(1).unwrap(), Entry::Notice(text) if text == "Permission change refused: closed")
    );
    assert_eq!(
        reader.snapshot_end(),
        end,
        "display projection cannot rewrite audit history"
    );
}

#[test]
fn card_recipes_match_full_ingest_at_every_saved_prefix_and_across_pages() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("cards.ledger");
    let mut log = EventLog::open_segmented(declarations(), "cards", root, 4096).unwrap();
    let mut history = History::recover(log.reader(), 0).unwrap();
    let mut full = Vec::new();
    let first = append(&mut log, ce::TOOL_EXEC_STARTED, start(json!("old"), "Run"));
    assert_eq!(
        history.catch_up(first.seq).unwrap(),
        ingest(&mut full, &first)
    );
    for index in 0..140 {
        let event = append(
            &mut log,
            ce::USER_MESSAGE,
            json!({"text":format!("message {index}")}),
        );
        ingest(&mut full, &event);
        history.catch_up(event.seq).unwrap();
    }
    let late = json!({"call":"old","status":"ok","result":{
        "background":true,"changed":"must-not-appear",
        "editDiff":{"hunks":[],"truncated":false}
    }});
    let events = vec![
        (ce::WAKE, wake("old", json!({"error":"unknown one"}))),
        (ce::WAKE, wake("old", json!({"error":"unknown two"}))),
        (ce::TOOL_EXEC_COMPLETED, late),
        (
            ce::WAKE,
            wake("old", json!({"exit_code":0,"stdout":"first"})),
        ),
        (
            ce::WAKE,
            wake(
                "old",
                json!({"exit_code":7,"stdout":"must-not-replace-first"}),
            ),
        ),
        (ce::TOOL_EXEC_STARTED, start(json!("old"), "Run")),
        (ce::TOOL_EXEC_STARTED, start(json!("old"), "Other")),
        (
            ce::TOOL_EXEC_COMPLETED,
            json!({"call":"old","status":"ok","result":{"background":true,"changed":"kept","editDiff":{"hunks":[],"truncated":false}}}),
        ),
        (ce::TOOL_EXEC_STARTED, start(json!("old"), "Other")),
        (ce::WAKE, wake("old", json!({"interrupted":"restart"}))),
        (
            ce::WAKE,
            wake("old", json!({"exit_code":0,"stdout":"later"})),
        ),
        (ce::TOOL_EXEC_STARTED, start(Value::Null, "Anonymous")),
        (
            ce::TOOL_EXEC_COMPLETED,
            json!({"call":"old","status":"ok","result":"anonymous wins before exact"}),
        ),
        (
            ce::TOOL_EXEC_COMPLETED,
            json!({"call":"old","status":"ok","result":"exact then settles"}),
        ),
        (ce::TOOL_EXEC_STARTED, start(Value::Null, "Run")),
        (ce::TOOL_EXEC_STARTED, start(Value::Null, "Run")),
        (ce::TOOL_EXEC_COMPLETED, json!({"status":"cancelled"})),
        (ce::WAKE, wake("unmatched", json!({"exit_code":1}))),
        (ce::TOOL_EXEC_STARTED, start(json!("unmatched"), "Run")),
        (
            ce::USER_MESSAGE,
            json!({"text":"images","images":[{"name":"one"},{"file":"two"}]}),
        ),
        (
            ce::MODEL_CALL_COMPLETED,
            json!({"reasoning":[{"kind":"text","text":"thought"}],"text":"between tools","toolCalls":[{"id":"next"}]}),
        ),
        (ce::OUTPUT_REPLY, json!({"text":"reply"})),
    ];
    for (kind, payload) in events {
        let event = append(&mut log, kind, payload);
        let expected_handled = ingest(&mut full, &event);
        assert_eq!(
            history.catch_up(event.seq).unwrap(),
            expected_handled,
            "{}",
            event.id
        );
        assert_eq!(
            history.load(0..history.len()).unwrap(),
            full,
            "{}",
            event.id
        );
        history.save().unwrap();
        history = History::recover(log.reader(), event.seq).unwrap();
        assert!(history.cold_reason().is_none());
        assert_eq!(
            history.load(0..history.len()).unwrap(),
            full,
            "restored {}",
            event.id
        );
    }
    let Entry::Tool(first) = &full[0] else {
        panic!("first command missing")
    };
    assert_eq!(first.status, ToolStatus::Ok);
    assert!(first.changed.is_none() && first.edit_diff.is_none());
    assert!(first.output.iter().any(|line| line.contains("first")));
    assert!(!first.output.iter().any(|line| line.contains("must-not")));
}

#[test]
fn warm_card_recovery_does_not_load_old_recipe_pages_and_reads_only_selected_cards() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("warm.ledger");
    let mut log = EventLog::open_segmented(declarations(), "cards", root.clone(), 4096).unwrap();
    for index in 0..1200 {
        append(
            &mut log,
            ce::OUTPUT_REPLY,
            json!({"text":format!("reply {index}")}),
        );
    }
    let end = log.reader().snapshot_end();
    let cold = History::recover(log.reader(), end).unwrap();
    assert!(cold.cold_reason().is_none());
    drop(cold);
    drop(log);
    let log = EventLog::open_segmented(declarations(), "cards", root, 4096).unwrap();
    let warm = History::recover(log.reader(), end).unwrap();
    assert!(warm.cold_reason().is_none());
    assert_eq!(warm.pages.read_count(), 0);
    assert_eq!(warm.get(1199).unwrap(), Entry::Agent("reply 1199".into()));
    assert_eq!(warm.pages.read_count(), 1);
    assert_eq!(warm.get(1198).unwrap(), Entry::Agent("reply 1198".into()));
    assert_eq!(warm.pages.read_count(), 1);
    assert_eq!(warm.group(1199).unwrap(), 1199..1200);
}

#[test]
fn causal_updates_reject_other_creations_and_v3_raw_call_projection_is_discarded() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = EventLog::open_segmented(
        declarations(),
        "owner",
        dir.path().join("incarnations.ledger"),
        4096,
    )
    .unwrap();
    let old = append(&mut log, ce::TOOL_EXEC_STARTED, start(json!("same"), "Run"));
    log.append(
        EventDraft::new(
            ce::TOOL_EXEC_COMPLETED,
            &[&old.id],
            json!({"call":"same","status":"ok","result":{"background":true,"job":"same"}}),
        ),
        "fixture",
    )
    .unwrap();
    let new = append(&mut log, ce::TOOL_EXEC_STARTED, start(json!("same"), "Run"));
    log.append(
        EventDraft::new(
            ce::TOOL_EXEC_COMPLETED,
            &[&new.id],
            json!({"call":"same","status":"ok","result":{"background":true,"job":"same"}}),
        ),
        "fixture",
    )
    .unwrap();
    let old_wake = log
        .append(
            EventDraft::new(ce::WAKE, &[&old.id], wake("same", json!({"exit_code":9}))),
            "fixture",
        )
        .unwrap();
    let reader = log.reader();
    reader
        .save_checkpoint(CONSUMER, 3, reader.snapshot_end(), &State::default())
        .unwrap();
    let history = History::recover(reader.clone(), reader.snapshot_end()).unwrap();
    assert_eq!(
        history.len(),
        2,
        "raw-call-only checkpoints must be rebuilt"
    );
    let mut poisoned = history.pages.get(1).unwrap();
    poisoned.wake = Some(old_wake.id);
    assert!(history
        .materialize(&poisoned)
        .unwrap_err()
        .to_string()
        .contains("another request incarnation"));
}

#[test]
fn invalid_recipe_sources_and_updates_are_errors_not_missing_cards() {
    let mut log = EventLog::in_memory(declarations(), "cards");
    let source = append(&mut log, ce::TOOL_EXEC_STARTED, start(json!("one"), "Run"));
    let other = append(
        &mut log,
        ce::TOOL_EXEC_COMPLETED,
        json!({"call":"other","status":"ok"}),
    );
    let mut entries = Vec::new();
    ingest(&mut entries, &source);
    let mut record = Record::new(&source.id, 0, &entries[0]);
    let get = |id: &str| {
        log.reader()
            .get(id)?
            .ok_or_else(|| invalid("absent source"))
    };
    record.completion = Some(other.id);
    assert!(record
        .materialize(get)
        .unwrap_err()
        .to_string()
        .contains("does not address"));
    record.completion = None;
    record.ordinal = 1;
    assert!(record
        .materialize(get)
        .unwrap_err()
        .to_string()
        .contains("ordinal"));
    record.ordinal = 0;
    record.source = "absent".into();
    assert!(record
        .materialize(get)
        .unwrap_err()
        .to_string()
        .contains("absent"));
}

#[test]
fn an_event_of_another_stream_is_refused_and_a_shared_one_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first.ledger");
    let mut log = EventLog::open(declarations(), "first", Some(first.clone())).unwrap();
    let shared = append(&mut log, ce::USER_MESSAGE, json!({"text": "one"}));
    let place = dir.path().join("second.ledger");
    EventLog::fork(&first, 1, &place, "second").unwrap();
    let branch = LogReader::segmented_snapshot(&place).unwrap();
    let empty = || History::recover(branch.clone(), 0).unwrap();
    empty().observe(&shared).unwrap();
    for stream in ["second", "third"] {
        let foreign = EventEnvelope {
            stream: stream.into(),
            ..shared.clone()
        };
        assert!(empty().observe(&foreign).is_err(), "{stream}");
    }
}

/// The kernel names the request, not its call, and the request can be a copy
/// that a gate passed on.
#[test]
fn an_interruption_ends_the_cards_of_the_requests_it_names() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("interrupted.ledger");
    let mut log = EventLog::open_segmented(declarations(), "cut", path, 4096).unwrap();
    let mut history = History::recover(log.reader(), 0).unwrap();
    let mut add = |kind: &str, causes: &[&str], payload: Value| {
        let draft = EventDraft::new(kind, causes, payload);
        log.append(draft, "fixture").unwrap()
    };
    let call = |id: &str| json!({"call": id, "tool": "Send", "arguments": {}});
    let one = add(ce::TOOL_EXEC_STARTED, &[], call("one"));
    let passed_on = add(ce::TOOL_EXEC_STARTED, &[&one.id], call("one"));
    let two = add(ce::TOOL_EXEC_STARTED, &[], call("two"));
    let three = add(ce::TOOL_EXEC_STARTED, &[], call("three"));
    // The person says stop, which ends no call by itself.
    let stop = add(ce::INTERRUPTED, &[], json!({"by": "user"}));
    let check = |history: &mut History, through: u64, expected: [ToolStatus; 3]| {
        history.catch_up(through).unwrap();
        history.save().unwrap();
        let restored = History::recover(history.reader.clone(), through).unwrap();
        assert_eq!(restored.cold_reason(), None);
        for history in [&*history, &restored] {
            let cards = history.load(0..history.len()).unwrap();
            let statuses = cards.iter().map(|entry| match entry {
                Entry::Tool(card) => card.status,
                other => panic!("{other:?}"),
            });
            assert_eq!(statuses.collect::<Vec<_>>(), expected);
            let last = expected[2] == ToolStatus::Running;
            assert_eq!(history.last_tool_running(), last);
        }
    };
    use ToolStatus::{Ok, Running, Unknown};
    check(&mut history, stop.seq, [Running, Running, Running]);
    let ended = add(ce::INTERRUPTED, &[&passed_on.id], json!({"by": "crash"}));
    check(&mut history, ended.seq, [Unknown, Running, Running]);
    let ended = add(
        ce::INTERRUPTED,
        &[&two.id, &three.id, &stop.id],
        json!({"by": "host"}),
    );
    check(&mut history, ended.seq, [Unknown, Unknown, Unknown]);
    // What the tool says itself counts, also if it comes afterwards.
    let late = json!({"call": "two", "status": "ok", "result": "done"});
    let late = add(ce::TOOL_EXEC_COMPLETED, &[&two.id], late);
    check(&mut history, late.seq, [Unknown, Ok, Unknown]);
    // A result for nobody in particular is none of theirs.
    let stray = add(
        ce::TOOL_EXEC_COMPLETED,
        &[],
        json!({"call": "one", "status": "ok"}),
    );
    check(&mut history, stray.seq, [Unknown, Ok, Unknown]);
}

/// A command can end behind the back of its component: cut off, then reported
/// by its wake, and then by the component after all.
#[test]
fn a_late_result_of_a_command_that_has_ended_is_no_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("late.ledger");
    let mut log = EventLog::open_segmented(declarations(), "late", path, 4096).unwrap();
    let started = append(&mut log, ce::TOOL_EXEC_STARTED, start(json!("job"), "Run"));
    for (kind, payload) in [
        (ce::INTERRUPTED, json!({"by": "crash"})),
        (ce::WAKE, wake("job", json!({"exit_code": 0}))),
        (
            ce::TOOL_EXEC_COMPLETED,
            json!({"call": "job", "status": "ok"}),
        ),
    ] {
        let draft = EventDraft::new(kind, &[&started.id], payload);
        log.append(draft, "fixture").unwrap();
    }
    for split in 0..=4 {
        let mut history = History::recover(log.reader(), split).unwrap();
        history.catch_up(4).unwrap();
        let Entry::Tool(card) = history.get(0).unwrap() else {
            panic!("the command has no card");
        };
        assert_eq!(card.status, ToolStatus::Ok, "from {split}");
        assert_eq!(history.len(), 1);
    }
}
