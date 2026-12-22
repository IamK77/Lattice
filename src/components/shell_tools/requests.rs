//! What a person asked about a command that is being waited for.
//!
//! Read from the ledger, where it is before anyone is handed it. A delivery may
//! have to queue behind the very commands it is about, which can keep every
//! worker busy, and an interrupt cancels only what the kernel already knows to
//! be running.

use std::io;

use super::MOVE_CHANNEL;
use crate::components::interruption;
use crate::{core_events as ce, EventEnvelope, LogReader};

#[cfg(test)]
#[path = "requests/tests.rs"]
mod tests;

#[derive(Debug, PartialEq)]
pub(super) enum Asked {
    Stop,
    /// Go on in the background, by this event
    Move(String),
}

pub(super) struct Requests<'a> {
    /// The request the command runs for
    started: &'a str,
    /// The instances that may ask for a move
    controllers: &'a [String],
    /// Everything up to this event has been looked at
    read_to: u64,
    /// The last look failed, and that has been said
    unreadable: bool,
}

impl<'a> Requests<'a> {
    /// About the command that runs for `started`, event number `seq`.
    pub fn new(started: &'a str, seq: u64, controllers: &'a [String]) -> Self {
        Self {
            started,
            controllers,
            read_to: seq,
            unreadable: false,
        }
    }

    /// What was asked since the last look. A stop counts more than a move that
    /// has not been carried out.
    pub fn look(&mut self, log: &LogReader) -> Option<Asked> {
        let through = log.snapshot_end();
        if through <= self.read_to {
            return None;
        }
        self.settle(through, self.find(log, through))
    }

    /// What could not be read is looked at again next time: a frontend that
    /// asked is waiting to see what comes of it.
    fn settle(&mut self, through: u64, found: io::Result<Option<Asked>>) -> Option<Asked> {
        match found {
            Ok(asked) => {
                self.read_to = through;
                self.unreadable = false;
                asked
            }
            Err(error) => {
                if !std::mem::replace(&mut self.unreadable, true) {
                    eprintln!("cannot look for requests about a running command: {error}");
                }
                None
            }
        }
    }

    fn find(&self, log: &LogReader, through: u64) -> io::Result<Option<Asked>> {
        let mut ids = Vec::new();
        log.try_visit_header_range(self.read_to + 1, through, |headers| {
            let wanted = headers
                .iter()
                .filter(|header| match header.event_type.as_str() {
                    ce::INTERRUPTED => true,
                    ce::EXTERNAL_INPUT => self.controllers.contains(&header.source),
                    _ => false,
                });
            ids.extend(wanted.map(|header| header.id.clone()));
            Ok(())
        })?;
        let mut moved_by = None;
        for id in ids {
            let Some(event) = log.get(&id)? else {
                continue;
            };
            if event.event_type == ce::INTERRUPTED {
                if interruption::is_stop(&event) {
                    return Ok(Some(Asked::Stop));
                }
            } else if self.asks_to_move(&event) {
                moved_by.get_or_insert(id);
            }
        }
        Ok(moved_by.map(Asked::Move))
    }

    fn asks_to_move(&self, input: &EventEnvelope) -> bool {
        input.payload["channel"] == MOVE_CHANNEL && input.payload["started"] == self.started
    }
}
