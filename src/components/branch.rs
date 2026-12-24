//! What a conversation that branches from another one leaves behind.
//!
//! A branch shares events with the stream it was taken from, but not what that
//! stream has at work: its timers, watches, commands and experts go on there, or
//! ended with it. A component that finds one of them among the shared events
//! must neither start nor settle it, and says once that it is not here.

use std::io;

use serde_json::{json, Value};

use crate::{core_events as ce, EventDraft, LogReader};

pub(super) struct Branch {
    /// The number of the last shared event, 0 without a branch
    shared: u64,
    /// This is the first process that runs the branch.
    new: bool,
    /// Where the process began that ran the other stream at the branch point,
    /// if that matters to a new branch
    since: u64,
}

impl Branch {
    pub fn of(reader: &LogReader) -> io::Result<Self> {
        let shared = reader.shared()?;
        let (mut new, mut since) = (false, 0);
        if shared > 0 {
            // Each process that runs a stream begins by saying so.
            reader.scan_back_headers(|header, _| {
                let begins = [ce::STREAM_OPENED, ce::STREAM_RESUMED];
                if !begins.contains(&header.event_type.as_str()) {
                    return Ok(None);
                }
                if header.seq > shared {
                    new = header.seq == shared + 1;
                    return Ok((!new).then_some(()));
                }
                since = header.seq;
                Ok(Some(()))
            })?;
        }
        Ok(Self { shared, new, since })
    }

    /// Whether it was started by the process that the other stream had at the
    /// branch point. Some things end with their process.
    pub fn same_process(&self, seq: u64) -> bool {
        seq > self.since
    }

    /// Whether what the event with this number started was left behind.
    pub fn left(&self, seq: u64) -> bool {
        seq <= self.shared
    }

    /// What to tell the model about something left behind, or nothing if it has
    /// been told. `cause` is the call that started it.
    pub fn note(&self, source: &str, what: &str, body: Value, cause: &str) -> Option<EventDraft> {
        let summary = format!(
            "{what} belongs to the conversation that this one branches from. It is not \
             running here, and nothing more will be heard of it."
        );
        let note = json!({"source": source, "summary": summary, "body": body, "quiet": true});
        self.new.then(|| EventDraft::new(ce::WAKE, &[cause], note))
    }
}
