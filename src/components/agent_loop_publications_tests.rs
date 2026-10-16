use super::*;
use crate::{EventDraft, EventEnvelope, EventLog};
use sha2::{Digest, Sha256};

fn user(log: &mut EventLog, text: &str) -> EventEnvelope {
    log.append(
        EventDraft::new(ce::USER_MESSAGE, &[], json!({"text":text})),
        "ui",
    )
    .unwrap()
}

fn reply(log: &mut EventLog, owner: &str, cause: &str, text: &str) -> EventEnvelope {
    log.append(
        EventDraft::new(
            ce::OUTPUT_REPLY,
            &[cause],
            json!({"text":text,"error":null,"cancelled":false,"verification":{"basis":"reasoned"}}),
        ),
        owner,
    )
    .unwrap()
}

fn ids(input: &Value) -> Vec<String> {
    input["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["event"].as_str().map(str::to_owned))
        .collect()
}

#[test]
fn published_views_sort_late_deliveries_without_admitting_gated_inputs_or_foreign_replies() {
    for disk in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut log = if disk {
            EventLog::open_segmented(
                ce::core_event_decls(),
                "public-material",
                dir.path().join("history.ledger"),
                1024 * 1024,
            )
            .unwrap()
        } else {
            EventLog::in_memory(ce::core_event_decls(), "public-material")
        };
        let reader = log.reader();
        let first = user(&mut log, "first");
        let mut live = AgentLoop::with_reflexion(None);
        live.accept_material(&reader, &first, "loop").unwrap();
        let queued = user(&mut log, "not delivered yet");
        let one = reply(&mut log, "loop", &first.id, "first public reply");
        reply(&mut log, "another-loop", &first.id, "foreign public reply");
        assert_eq!(
            ids(&live.request_material(&reader, "loop").unwrap()),
            vec![first.id.clone(), one.id.clone()]
        );
        let two = reply(&mut log, "loop", &first.id, "second public reply");
        let without_queued = live.request_material(&reader, "loop").unwrap();
        assert_eq!(
            ids(&without_queued),
            vec![first.id.clone(), one.id.clone(), two.id.clone()]
        );
        assert_eq!(
            live.request_material(&reader, "loop").unwrap(),
            without_queued
        );
        live.accept_material(&reader, &queued, "loop").unwrap();
        assert_eq!(
            ids(&live.request_material(&reader, "loop").unwrap()),
            vec![first.id, queued.id, one.id, two.id]
        );
        let next = user(&mut log, "next");
        live.accept_material(&reader, &next, "loop").unwrap();
        let expected = live.request_material(&reader, "loop").unwrap();
        let mut cold = AgentLoop::with_reflexion(None);
        cold.accept_material(&reader, &next, "loop").unwrap();
        assert_eq!(cold.request_material(&reader, "loop").unwrap(), expected);
        let mut warm = AgentLoop::with_reflexion(None);
        warm.accept_material(&reader, &next, "loop").unwrap();
        if disk {
            assert_eq!(warm.material.parts.stats(), (0, 0));
        }
        assert_eq!(warm.request_material(&reader, "loop").unwrap(), expected);
        assert!(warm.awaiting_model.is_none() && !warm.round_open());
        assert!(warm.unseen_inputs.is_empty() && warm.work_inputs.is_empty());
    }
}

#[test]
fn old_v5_checkpoints_keep_their_shape_and_cannot_cross_public_material_modes() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = EventLog::open_segmented(
        ce::core_event_decls(),
        "mode",
        dir.path().join("mode.ledger"),
        1024 * 1024,
    )
    .unwrap();
    let first = user(&mut log, "first");
    let public = reply(&mut log, "loop", &first.id, "public");
    reply(&mut log, "another-loop", &first.id, "not ours");
    let reader = log.reader();
    let through = reader.snapshot_end();
    // Pin compatibility with the existing default cache, not a new helper's
    // self-reported version. A missing field is the old ReAct projection.
    let key = format!("minimal-loop-material-{:x}", Sha256::digest(b"loop"));
    let mut react = AgentLoop::from_config(None);
    react.sync_material(&reader, through, "loop").unwrap();
    assert_eq!(react.material.parts.collect(), vec![first.id.clone()]);
    let old = reader
        .load_checkpoint::<Value>(&key, 5, through)
        .unwrap()
        .state
        .unwrap();
    assert!(old.get("include_replies").is_none());
    let mut reflexion = AgentLoop::with_reflexion(None);
    reflexion.sync_material(&reader, through, "loop").unwrap();
    assert_eq!(
        reflexion.material.parts.collect(),
        vec![first.id.clone(), public.id]
    );
    let expanded = reader
        .load_checkpoint::<Value>(&key, 5, through)
        .unwrap()
        .state
        .unwrap();
    assert_eq!(expanded["include_replies"], true);
    let mut react = AgentLoop::from_config(None);
    react.sync_material(&reader, through, "loop").unwrap();
    assert_eq!(react.material.parts.collect(), vec![first.id]);
    assert!(reader
        .load_checkpoint::<Value>(&key, 5, through)
        .unwrap()
        .state
        .unwrap()
        .get("include_replies")
        .is_none());
}

#[test]
fn buffered_replies_match_watermark_causes_and_emission_order_not_just_text() {
    let mut log = EventLog::in_memory(ce::core_event_decls(), "pending");
    let first = user(&mut log, "first");
    let mut loop_ = AgentLoop::with_reflexion(None);
    loop_
        .accept_material(&log.reader(), &first, "loop")
        .unwrap();
    let other = user(&mut log, "gated");
    let old = reply(&mut log, "loop", &first.id, "identical");
    loop_
        .publications
        .as_mut()
        .unwrap()
        .emitting(old.seq, &[&first.id], &old.payload);
    let unrelated = reply(&mut log, "loop", &other.id, "identical");
    let pending = loop_.request_material(&log.reader(), "loop").unwrap();
    assert_eq!(loop_.publications.as_ref().unwrap().pending.len(), 1);
    assert_eq!(
        pending["parts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p.get("inline").is_some())
            .count(),
        1
    );
    let actual = reply(&mut log, "loop", &first.id, "identical");
    let recorded = loop_.request_material(&log.reader(), "loop").unwrap();
    assert!(loop_.publications.as_ref().unwrap().pending.is_empty());
    assert_eq!(
        ids(&recorded),
        vec![first.id, old.id, unrelated.id, actual.id]
    );
    assert!(recorded["parts"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p.get("inline").is_none()));
    assert_eq!(
        loop_.request_material(&log.reader(), "loop").unwrap(),
        recorded
    );
}

fn corrupt_page(root: &std::path::Path, state: &Value, index: usize) {
    let digest = state["pages"][index]["digest"]
        .as_array()
        .unwrap()
        .iter()
        .map(|byte| format!("{:02x}", byte.as_u64().unwrap()))
        .collect::<String>();
    std::fs::write(
        root.join(format!("cards-{digest}.json")),
        b"broken derived page",
    )
    .unwrap();
}

#[test]
fn public_history_page_repair_uses_the_same_mode_and_never_guesses_live_deliveries() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("pages.ledger");
    let mut log =
        EventLog::open_segmented(ce::core_event_decls(), "pages", root.clone(), 1024 * 1024)
            .unwrap();
    for index in 0..140 {
        let input = user(&mut log, &format!("question {index}"));
        reply(&mut log, "loop", &input.id, &format!("reply {index}"));
    }
    let reader = log.reader();
    let delivery = user(&mut log, "delivered");
    let mut loop_ = AgentLoop::with_reflexion(None);
    loop_.accept_material(&reader, &delivery, "loop").unwrap();
    let expected = loop_.request_material(&reader, "loop").unwrap();
    assert_eq!(ids(&expected).len(), 281);
    let blocked = user(&mut log, "still gated");
    reply(&mut log, "another-loop", &blocked.id, "foreign");
    let state = serde_json::to_value(loop_.parts.snapshot().unwrap()).unwrap();
    corrupt_page(&root, &state, 0);
    assert_eq!(loop_.request_material(&reader, "loop").unwrap(), expected);
    assert!(!ids(&expected).contains(&blocked.id));
    let next = user(&mut log, "a later actual delivery");
    loop_.accept_material(&reader, &next, "loop").unwrap();
    let state = serde_json::to_value(loop_.parts.snapshot().unwrap()).unwrap();
    corrupt_page(&root, &state, state["pages"].as_array().unwrap().len() - 1);
    assert!(
        loop_.request_material(&reader, "loop").is_err(),
        "a live-only page cannot be reconstructed by admitting gated history"
    );
    assert!(
        reader.get(&next.id).unwrap().is_some(),
        "the source ledger remains intact"
    );
}

#[test]
fn public_material_uses_headers_but_missing_identities_are_errors() {
    use std::io::Write;
    let mut source = EventLog::in_memory(ce::core_event_decls(), "headers");
    let first = user(&mut source, "first");
    let public = reply(&mut source, "loop", &first.id, "public");
    let delivered = user(&mut source, "last");
    let mut file = tempfile::NamedTempFile::new().unwrap();
    for event in [&first, &public, &delivered] {
        serde_json::to_writer(file.as_file_mut(), event).unwrap();
        file.write_all(b"\n").unwrap();
    }
    let log = EventLog::open(
        ce::core_event_decls(),
        "headers",
        Some(file.path().to_owned()),
    )
    .unwrap();
    file.as_file().set_len(0).unwrap();
    let mut loop_ = AgentLoop::with_reflexion(None);
    loop_
        .accept_material(&log.reader(), &delivered, "loop")
        .unwrap();
    assert_eq!(
        ids(&loop_.request_material(&log.reader(), "loop").unwrap()),
        vec![first.id, public.id.clone(), delivered.id]
    );
    assert!(log.reader().get(&public.id).is_err());
    loop_
        .parts
        .push("missing-recorded-event".into(), false)
        .unwrap();
    assert!(loop_
        .request_material(&log.reader(), "loop")
        .unwrap_err()
        .to_string()
        .contains("material event is missing"));
}
