//! The commands a conversation is waiting for, folded from its ledger.
//!
//! A command is listed from the moment the shell says that its process runs
//! until its call has an outcome. A request for a command is not enough: a gate
//! may be holding it, and nothing runs yet.

use std::collections::HashMap;
use std::io;

use crate::components::shell_tools::{COMMAND_STARTED, MOVE_CHANNEL};
use crate::{core_events as ce, EventEnvelope, LogReader};

#[cfg(test)]
#[path = "commands/tests.rs"]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    /// The request it runs for. This is what identifies it, here and to
    /// [`Session::move_to_background`](crate::Session::move_to_background).
    pub started: String,
    /// The command, on one line
    pub summary: String,
    /// When its process started, in epoch milliseconds
    pub since: Option<i64>,
    /// Somebody asked for it to go on in the background, and it has not been
    /// settled yet whether it does.
    pub moving: bool,
    /// The event that first asked for its call
    asked: u64,
}

/// Why a command is not waited for any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    /// It goes on in the background.
    Background,
    Finished,
    /// An interrupt stopped it.
    Stopped,
    /// Whatever ran it is gone, so nobody can tell.
    Unknown,
}

#[derive(Clone, Debug, Default)]
pub struct Commands {
    waiting: Vec<Command>,
    /// The calls without an outcome, by the event that first asked for each. A
    /// call is requested several times over, once by each gate it passes.
    asked: HashMap<String, u64>,
}

impl Commands {
    /// What is waited for after event `through`. Reads back only to the start
    /// of the running process: nothing from before it is waited for any more.
    pub fn recover(reader: &LogReader, through: u64) -> io::Result<Self> {
        let mut start = 1;
        reader.scan_back_headers(|header, _| {
            let began = matches!(
                header.event_type.as_str(),
                ce::STREAM_OPENED | ce::STREAM_RESUMED
            );
            if !began || header.seq > through {
                return Ok(None);
            }
            start = header.seq;
            Ok(Some(()))
        })?;
        let mut commands = Self::default();
        reader.visit_range(start, through, |events| {
            for event in events {
                commands.observe(event);
            }
            Ok(())
        })?;
        Ok(commands)
    }

    /// In the order the model asked for them, which is that of their cards.
    pub fn waiting(&self) -> &[Command] {
        &self.waiting
    }

    /// Take in the next event, and say which commands it settled.
    pub fn observe(&mut self, event: &EventEnvelope) -> Vec<(Command, Ending)> {
        match event.event_type.as_str() {
            // The process that waited for them is gone.
            ce::STREAM_OPENED | ce::STREAM_RESUMED => *self = Self::default(),
            // A turn ends with none of its calls open.
            ce::TURN_COMPLETED => self.asked.clear(),
            ce::TOOL_EXEC_STARTED => {
                if let Some(call) = event.payload["call"].as_str() {
                    self.asked.entry(call.to_string()).or_insert(event.seq);
                }
            }
            // The agent does not wait for what it put in the background itself.
            COMMAND_STARTED if event.payload["background"] != true => {
                if let Some(started) = event.causes.first() {
                    let command = event.payload["commandPreview"].as_str().unwrap_or_default();
                    let call = event.payload["call"].as_str().unwrap_or_default();
                    let asked = self.asked.get(call).copied().unwrap_or(event.seq);
                    let at = self.waiting.partition_point(|other| other.asked <= asked);
                    let command = Command {
                        started: started.clone(),
                        summary: command.split_whitespace().collect::<Vec<_>>().join(" "),
                        since: crate::timestamp::parse_millis(&event.time),
                        moving: false,
                        asked,
                    };
                    self.waiting.insert(at, command);
                }
            }
            ce::EXTERNAL_INPUT if event.payload["channel"] == MOVE_CHANNEL => {
                if let Some(started) = event.payload["started"].as_str() {
                    self.expect_move(started);
                }
            }
            kind if ce::is_outcome(kind) => {
                if let Some(call) = event.payload["call"].as_str() {
                    self.asked.remove(call);
                }
                let ending = match event.payload["status"].as_str() {
                    None => Ending::Unknown,
                    Some("cancelled") => Ending::Stopped,
                    Some(_) if event.payload["result"]["background"] == true => Ending::Background,
                    Some(_) => Ending::Finished,
                };
                let ended = |command: &mut Command| ce::ends_call(event, &command.started);
                return self
                    .waiting
                    .extract_if(.., ended)
                    .map(|command| (command, ending))
                    .collect();
            }
            _ => {}
        }
        Vec::new()
    }

    /// Note a request to move a command, before the ledger shows it.
    pub fn expect_move(&mut self, started: &str) {
        for command in &mut self.waiting {
            command.moving |= command.started == started;
        }
    }
}
