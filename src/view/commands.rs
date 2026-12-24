//! The commands and experts a conversation is waiting for, folded from its
//! ledger.
//!
//! A command is listed from the moment the shell says that its process runs
//! until its call has an outcome. A request for a command is not enough: a gate
//! may be holding it, and nothing runs yet. An expert is listed from the moment
//! it is sent, even if it waits for others to be done first.

use std::collections::HashMap;
use std::io;

use crate::components::shell_tools::{COMMAND_STARTED, MOVE_CHANNEL};
use crate::components::subagent::{STREAM_BEGAN, STREAM_REQUESTED};
use crate::{core_events as ce, EventEnvelope, LogReader};

#[cfg(test)]
#[path = "commands/tests.rs"]
mod tests;

/// What it is that the conversation waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Command,
    /// An expert, which has begun, or waits for others to be done.
    Expert {
        began: bool,
    },
}

/// A command, or an expert, that the conversation waits for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub kind: Kind,
    /// The request it runs for. This is what identifies it, here and to
    /// [`Session::move_to_background`](crate::Session::move_to_background).
    pub started: String,
    /// The command, or the name of the expert and its task, on one line
    pub summary: String,
    /// When its process started or it was sent, in epoch milliseconds
    pub since: Option<i64>,
    /// Somebody asked for it to go on in the background, and it has not been
    /// settled yet whether it does.
    pub moving: bool,
    /// The event that first asked for its call
    asked: u64,
}

/// As much as anybody reads on one line. The task of an expert may be pages long.
const LINE_CHARS: usize = 400;

/// Why something is not waited for any more.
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

    /// Take in the next event, and say what it settled.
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
                let command = event.payload["commandPreview"].as_str().unwrap_or_default();
                self.wait_for(event, Kind::Command, one_line(command));
            }
            STREAM_REQUESTED if event.payload["background"] == false => {
                let expert = event.payload["expert"].as_str().unwrap_or("expert");
                let task = event.payload["prompt"].as_str().unwrap_or_default();
                let mut summary = one_line(expert);
                let task = one_line(task);
                if !task.is_empty() {
                    summary.push_str(&format!(" · {task}"));
                }
                self.wait_for(event, Kind::Expert { began: false }, summary);
            }
            STREAM_BEGAN => {
                for expert in &mut self.waiting {
                    if event.causes.contains(&expert.started) {
                        expert.kind = Kind::Expert { began: true };
                    }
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

    /// List what runs for the request that `event` names as its first cause.
    fn wait_for(&mut self, event: &EventEnvelope, kind: Kind, summary: String) {
        let Some(started) = event.causes.first() else {
            return;
        };
        let call = event.payload["call"].as_str().unwrap_or_default();
        let asked = self.asked.get(call).copied().unwrap_or(event.seq);
        let at = self.waiting.partition_point(|other| other.asked <= asked);
        let command = Command {
            kind,
            started: started.clone(),
            summary,
            since: crate::timestamp::parse_millis(&event.time),
            moving: false,
            asked,
        };
        self.waiting.insert(at, command);
    }

    /// Note a request to move one of them, before the ledger shows it.
    pub fn expect_move(&mut self, started: &str) {
        for command in &mut self.waiting {
            command.moving |= command.started == started;
        }
    }
}

/// The words of `text`, without anything that is not text.
fn one_line(text: &str) -> String {
    let words = text.split(|c: char| c.is_whitespace() || c.is_control());
    let mut line = String::new();
    for word in words.filter(|word| !word.is_empty()) {
        if !line.is_empty() {
            line.push(' ');
        }
        let room = LINE_CHARS.saturating_sub(line.chars().count());
        if room == 0 {
            break;
        }
        line.extend(word.chars().take(room));
    }
    line
}
