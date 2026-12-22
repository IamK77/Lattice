//! Answers to the `read` lines of the feature `history.read`.
//!
//! A component in a process of its own asks for events instead of reading the
//! ledger's files, so their format is no contract, and it sees exactly what an
//! in-process component sees through [`Ctx::log`](crate::Ctx::log) and
//! [`Ctx::foreign_log`](crate::Ctx::foreign_log).

use serde_json::{json, Value};

use super::ForeignReaders;
use crate::kernel::log::LogReader;

const BAD_REQUEST: &str = "history.bad_request";
const DEFAULT_LIMIT: u64 = 50;
const MOST_EVENTS: u64 = 500;
/// Of recorded events. One that is larger still comes, alone.
const MOST_BYTES: u64 = 1024 * 1024;

#[derive(Clone)]
pub(super) struct History {
    own: LogReader,
    foreign: ForeignReaders,
    /// Answer as if the ledger could not be read. Only the exam does this.
    pub(super) broken: bool,
}

impl History {
    pub(super) fn new(own: LogReader, foreign: ForeignReaders) -> Self {
        Self {
            own,
            foreign,
            broken: false,
        }
    }

    /// The line that answers this `read`.
    pub(super) fn answer(&self, read: &Value) -> Value {
        let mut result = match self.look_up(read) {
            Ok(result) => result,
            Err((code, message)) => json!({"error": {"code": code, "message": message}}),
        };
        result["req"] = read["req"].clone();
        json!({"readResult": result})
    }

    fn look_up(&self, read: &Value) -> Result<Value, (&'static str, String)> {
        let malformed = |problem: &str| (BAD_REQUEST, problem.to_string());
        let number = |field: &str| match &read[field] {
            Value::Null => Ok(None),
            value => match value.as_u64() {
                Some(number) if number > 0 => Ok(Some(number)),
                _ => Err(malformed(&format!("{field} must be a positive integer"))),
            },
        };
        let log = match &read["stream"] {
            Value::Null => &self.own,
            Value::String(stream) if stream == self.own.stream() => &self.own,
            Value::String(stream) => self.foreign.get(stream).ok_or_else(|| {
                let problem = format!("this component may not observe a stream {stream:?}");
                ("history.unknown_stream", problem)
            })?,
            _ => return Err(malformed("stream must be a string")),
        };
        let unreadable = |error: std::io::Error| ("history.unreadable", error.to_string());
        let found = match read["op"].as_str() {
            Some("get") => {
                let id = read["id"].as_str();
                let id = id.ok_or_else(|| malformed("get needs the id of an event"))?;
                json!({"event": log.get(id).map_err(unreadable)?})
            }
            Some("page") => {
                let types: Vec<&str> = match &read["types"] {
                    Value::Null => Vec::new(),
                    types => {
                        let types = types
                            .as_array()
                            .map(|types| types.iter().map(Value::as_str));
                        let types = types.and_then(|types| types.collect::<Option<_>>());
                        types.ok_or_else(|| malformed("types must be a list of strings"))?
                    }
                };
                let end = log.snapshot_end() + 1;
                let before = number("before")?.unwrap_or(end).min(end);
                let limit = number("limit")?.unwrap_or(DEFAULT_LIMIT).min(MOST_EVENTS);
                let page = log.page_of_types_before(before, &types, limit as usize, MOST_BYTES);
                let page = page.map_err(unreadable)?;
                json!({"events": page.iter().map(|event| event.as_ref()).collect::<Vec<_>>()})
            }
            _ => return Err(malformed("op must be \"get\" or \"page\"")),
        };
        if self.broken {
            return Err((
                "history.unreadable",
                "the exam plays a ledger that cannot be read".into(),
            ));
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::core_events as ce;
    use crate::{EventDraft, EventLog};
    use std::sync::Arc;

    /// `count` messages of this size, with a wake after every tenth.
    fn log(root: &std::path::Path, count: usize, size: usize) -> EventLog {
        let path = root.join("fixture.ledger");
        let types = ce::core_event_decls();
        // Small segments, so that pages cross them.
        let mut log = EventLog::open_segmented(types, "fixture", path, 4096).unwrap();
        for number in 1..=count {
            let text = format!("{number} {}", "x".repeat(size));
            let said = EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": text}));
            log.append(said, "ui").unwrap();
            if number % 10 == 0 {
                let wake = EventDraft::new(ce::WAKE, &[], json!({"source": "clock"}));
                log.append(wake, "ui").unwrap();
            }
        }
        log
    }

    fn page(history: &History, mut read: Value) -> Vec<u64> {
        read["op"] = json!("page");
        let answer = history.answer(&read);
        let events = answer["readResult"]["events"].as_array();
        let events = events.unwrap_or_else(|| panic!("{answer}"));
        events.iter().map(|e| e["seq"].as_u64().unwrap()).collect()
    }

    #[test]
    fn a_branch_finds_shared_events_and_no_others_of_its_parent() {
        let root = tempfile::tempdir().unwrap();
        let mut parent = log(root.path(), 20, 10);
        let (path, types) = (root.path().join("b.ledger"), ce::core_event_decls());
        EventLog::fork(&root.path().join("fixture.ledger"), 15, &path, "b").unwrap();
        let say = |log: &mut EventLog| {
            let said = EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": "later"}));
            log.append(said, "ui").unwrap()
        };
        let mut branch = EventLog::open(types, "b", Some(path)).unwrap();
        let (own, later) = (say(&mut branch), say(&mut parent));
        let events = parent.replay(1).unwrap();
        let history = History::new(branch.reader(), Arc::default());
        let get = |id: &str| history.answer(&json!({"op": "get", "id": id}))["readResult"].clone();
        for event in &events[..15] {
            assert_eq!(get(&event.id)["event"], json!(event));
        }
        assert_eq!(get(&own.id)["event"], json!(own));
        // Its own event 16 has the number of one of the parent's.
        for event in events[15..].iter().chain([&later]) {
            assert_ne!(get(&event.id)["event"], json!(event));
        }
        let all: Vec<u64> = (1..=16).collect();
        assert_eq!(page(&history, json!({"limit": 500})), all);
        // The parent as a stream is another matter, and has to be allowed.
        let other = json!({"op": "page", "stream": "fixture"});
        let code = &history.answer(&other)["readResult"]["error"]["code"];
        assert_eq!(code, "history.unknown_stream");
    }

    #[test]
    fn pages_lead_back_to_the_beginning_whatever_they_are_filtered_by() {
        let root = tempfile::tempdir().unwrap();
        let log = log(root.path(), 200, 10);
        let history = History::new(log.reader(), Arc::default());
        for (types, wanted) in [
            (json!(null), (1..=220).collect::<Vec<u64>>()),
            (
                json!([ce::WAKE]),
                (1..=20).map(|tenth| tenth * 11).collect(),
            ),
            (json!(["nobody.sends.this"]), vec![]),
        ] {
            for limit in [1, 7, 500] {
                let (mut seen, mut before) = (Vec::new(), None);
                loop {
                    let read = json!({"types": types, "limit": limit, "before": before});
                    let events = page(&history, read);
                    assert!(events.len() <= limit);
                    let Some(first) = events.first() else { break };
                    before = Some(*first);
                    seen.splice(0..0, events);
                }
                assert_eq!(seen, wanted, "{types} by {limit}");
            }
        }
        assert_eq!(page(&history, json!({})).len(), 50);
        assert_eq!(page(&history, json!({"before": 1})), Vec::<u64>::new());
        assert_eq!(
            page(&history, json!({"before": 9999, "limit": 2})),
            [219, 220]
        );
    }

    #[test]
    fn a_page_has_a_limit_in_events_and_in_bytes() {
        let root = tempfile::tempdir().unwrap();
        let many = log(root.path(), 600, 10);
        let history = History::new(many.reader(), Arc::default());
        assert_eq!(page(&history, json!({"limit": 100_000})).len(), 500);

        let root = tempfile::tempdir().unwrap();
        let mut large = log(root.path(), 9, 300_000);
        let history = History::new(large.reader(), Arc::default());
        assert_eq!(page(&history, json!({})), [7, 8, 9]);
        let huge = json!({"text": "x".repeat(2_000_000)});
        let huge = EventDraft::new(ce::USER_MESSAGE, &[], huge);
        large.append(huge, "ui").unwrap();
        assert_eq!(page(&history, json!({})), [10]);
    }
}
