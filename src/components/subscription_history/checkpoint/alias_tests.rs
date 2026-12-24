use super::*;
use crate::background_aliases::{operations::Resolver, Projection};

#[test]
fn delayed_alias_request_never_removes_a_reused_numeric_subscription_on_reopen() {
    for (create, cancel, field, kind) in [
        ("Schedule", "Unschedule", "timer", Kind::Timer),
        ("Watch", "Unwatch", "watch", Kind::Watch),
    ] {
        for warm in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let mut log = open(&temp.path().join("ledger"));
            let old = append(
                &mut log,
                ce::TOOL_EXEC_STARTED,
                &[],
                json!({"call":"old","tool":create,"arguments":{"interval_ms":1000,"path":"/fixture"}}),
            );
            append(
                &mut log,
                ce::TOOL_EXEC_COMPLETED,
                &[&old.id],
                json!({"call":"old","status":"ok","result":{(field):1}}),
            );
            let reader = log.reader();
            let aliases = Projection::recover(&reader, reader.snapshot_end()).unwrap();
            let alias = aliases.alias(&aliases.identities()[0]).unwrap();
            let mut request = json!({"call":"stop","tool":cancel,"arguments":{(field):alias}});
            Resolver::default().normalize(&reader, &mut request);
            assert_eq!(request["arguments"][field], 1);
            if warm {
                super::super::recover(&reader, kind).unwrap();
            }
            // While this normalized operation waits upstream, a different
            // incarnation acquires the numeric ID. Its creation is not a cause
            // of the cancellation and must never be removed by that request.
            let new = append(
                &mut log,
                ce::TOOL_EXEC_STARTED,
                &[],
                json!({"call":"new","tool":create,"arguments":{"interval_ms":1000,"path":"/fixture"}}),
            );
            append(
                &mut log,
                ce::TOOL_EXEC_COMPLETED,
                &[&new.id],
                json!({"call":"new","status":"ok","result":{(field):1}}),
            );
            let stop = append(&mut log, ce::TOOL_EXEC_STARTED, &[], request);
            append(
                &mut log,
                ce::TOOL_EXEC_COMPLETED,
                &[&stop.id],
                json!({"call":"stop","status":"error","error":{"code":"background.invalid_reference","message":"stale","blame":"request","retryable":false}}),
            );
            for _ in 0..2 {
                let recovered = super::super::recover(&reader, kind).unwrap();
                let causes: Vec<_> = recovered
                    .state
                    .live
                    .iter()
                    .map(|s| s.cause.as_str())
                    .collect();
                assert_eq!(causes, vec![new.id.as_str()]);
            }
        }
    }
}

/// The stop names the stream it was asked for in, which a branch is not.
#[test]
fn a_branch_knows_what_was_stopped_by_its_short_name_before_the_branch_point() {
    let temp = tempfile::tempdir().unwrap();
    let mut log = open(&temp.path().join("ledger"));
    let mut points = Vec::new();
    for call in ["stopped", "live", "once"] {
        let arguments = match call {
            "once" => json!({"delay_ms": 1000}),
            _ => json!({"delay_ms": 1, "interval_ms": 1000}),
        };
        let request = json!({"call": call, "tool": "Schedule", "arguments": arguments});
        let start = append(&mut log, ce::TOOL_EXEC_STARTED, &[], request);
        let id = points.len() + 1;
        let receipt = json!({"call": call, "status": "ok", "result": {"timer": id}});
        let receipt = append(&mut log, ce::TOOL_EXEC_COMPLETED, &[&start.id], receipt);
        points.push(receipt.seq);
    }
    let reader = log.reader();
    let aliases = Projection::recover(&reader, reader.snapshot_end()).unwrap();
    let first = aliases.alias(&aliases.identities()[0]).unwrap();
    let arguments = json!({"timer": first});
    let mut stop = json!({"call": "stop", "tool": "Unschedule", "arguments": arguments});
    Resolver::default().normalize(&reader, &mut stop);
    let stop = append(&mut log, ce::TOOL_EXEC_STARTED, &[], stop);
    let parent = temp.path().join("ledger");
    for (name, through, left) in [
        ("before", points[2], vec![1, 2, 3]),
        ("after", stop.seq, vec![2, 3]),
    ] {
        let place = temp.path().join(name);
        EventLog::fork(&parent, through, &place, name).unwrap();
        let branch = LogReader::segmented_snapshot(&place).unwrap();
        let state = super::super::recover(&branch, Kind::Timer).unwrap().state;
        assert!(state.live.is_empty());
        assert_eq!(state.left.iter().map(|t| t.id).collect::<Vec<_>>(), left);
        assert_eq!(state.next_id, 4, "a new timer gets a number of its own");
    }
    // Opened again itself, the one that fires once is over, for good.
    for _ in 0..2 {
        let state = super::super::recover(&reader, Kind::Timer).unwrap().state;
        assert_eq!(state.live.iter().map(|t| t.id).collect::<Vec<_>>(), [2]);
        assert!(state.left.is_empty());
    }
}

#[test]
fn a_branch_does_not_mention_a_timer_that_ended_with_an_earlier_process() {
    let temp = tempfile::tempdir().unwrap();
    let parent = temp.path().join("ledger");
    let mut log = open(&parent);
    let arguments = json!({"delay_ms": 1000});
    let request = json!({"call": "once", "tool": "Schedule", "arguments": arguments});
    let start = append(&mut log, ce::TOOL_EXEC_STARTED, &[], request);
    let receipt = json!({"call": "once", "status": "ok", "result": {"timer": 1}});
    let before = append(&mut log, ce::TOOL_EXEC_COMPLETED, &[&start.id], receipt).seq;
    let resumed =
        |from| json!({"lattice": "0", "resumed": "now", "fromSeq": from, "instances": {}});
    let after = append(&mut log, ce::STREAM_RESUMED, &[], resumed(before)).seq;
    for (name, through, left) in [("before", before, 1), ("after", after, 0)] {
        let place = temp.path().join(name);
        EventLog::fork(&parent, through, &place, name).unwrap();
        let types = ce::core_event_decls();
        let mut branch = EventLog::open(types, name, Some(place)).unwrap();
        append(&mut branch, ce::STREAM_RESUMED, &[], resumed(through));
        let state = super::super::recover(&branch.reader(), Kind::Timer).unwrap();
        assert_eq!(state.state.left.len(), left, "{name}");
    }
}
