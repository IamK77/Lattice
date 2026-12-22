//! The commands a conversation is waiting for, folded from its ledger.
//!
//! A command is listed from the moment the shell says that its process runs
//! until its call has an outcome. A request for a command is not enough: a gate
//! may be holding it, and nothing runs yet.

use std::collections::HashSet;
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
}

impl Commands {
    /// What is waited for after event `through`. Reads back only to the start
    /// of the running process: nothing from before it is waited for any more.
    pub fn recover(reader: &LogReader, through: u64) -> io::Result<Self> {
        let mut ended = HashSet::new();
        let mut running = Vec::new();
        reader.scan_back_headers(|header, _| {
            if header.seq > through {
                return Ok(None);
            }
            match header.event_type.as_str() {
                ce::STREAM_OPENED | ce::STREAM_RESUMED => return Ok(Some(())),
                COMMAND_STARTED if !header.causes.iter().any(|id| ended.contains(id)) => {
                    running.push(header.id.clone());
                }
                kind if ce::is_outcome(kind) => ended.extend(header.causes.iter().cloned()),
                _ => {}
            }
            Ok(None)
        })?;
        let mut commands = Self::default();
        for id in running.iter().rev() {
            if let Some(event) = reader.get(id)? {
                commands.observe(&event);
            }
        }
        Ok(commands)
    }

    /// In the order they started.
    pub fn waiting(&self) -> &[Command] {
        &self.waiting
    }

    /// Take in the next event, and say which commands it settled.
    pub fn observe(&mut self, event: &EventEnvelope) -> Vec<(Command, Ending)> {
        match event.event_type.as_str() {
            // The process that waited for them is gone.
            ce::STREAM_OPENED | ce::STREAM_RESUMED => self.waiting.clear(),
            // The agent does not wait for what it put in the background itself.
            COMMAND_STARTED if event.payload["background"] != true => {
                if let Some(started) = event.causes.first() {
                    let command = event.payload["commandPreview"].as_str().unwrap_or_default();
                    self.waiting.push(Command {
                        started: started.clone(),
                        summary: command.split_whitespace().collect::<Vec<_>>().join(" "),
                        since: crate::timestamp::parse_millis(&event.time),
                        moving: false,
                    });
                }
            }
            ce::EXTERNAL_INPUT if event.payload["channel"] == MOVE_CHANNEL => {
                if let Some(started) = event.payload["started"].as_str() {
                    self.expect_move(started);
                }
            }
            kind if ce::is_outcome(kind) => {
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

    /// Nothing more will be heard of any of them.
    pub fn abandon(&mut self) {
        self.waiting.clear();
    }
}
