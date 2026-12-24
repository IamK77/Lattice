//! The commands and experts a turn is waiting for, as the person sees them, and
//! moving one to the background.
//!
//! What runs, and what becomes of it, comes from the ledger through
//! [`lattice::view::commands`]. Only what this person is doing about it is kept
//! here: what they asked for, and what they have selected.

use super::activity;
use super::text::clip;
use super::theme::{ACCENT, DIM, FG};
use super::{ack, Ui};
use lattice::background_aliases::Reference;
use lattice::view::commands::{Command, Commands, Ending, Kind};
use lattice::view::View;
use lattice::{EventEnvelope, LogReader, Session};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

#[cfg(test)]
#[path = "running_commands/tests.rs"]
mod tests;

pub(super) const LIST_KEYS: &[&str] = &["↑↓ choose", "Enter move", "Esc cancel"];

/// Rows when there are several, and while choosing among them. The second is as
/// many commands as the shell runs at once.
const ROWS: usize = 3;
const LIST_ROWS: usize = 8;

#[derive(Default)]
pub(super) struct RunningCommands {
    commands: Commands,
    /// The moves this person asked for and has not been told the outcome of
    asked: Vec<String>,
    /// What is selected in the list, while the list is open. Rows shift when
    /// something ends, so it is never a row number.
    choice: Option<String>,
    /// The list closed by itself, and this is why. The person may be about to
    /// press a key for it.
    closed: Option<&'static str>,
    note: Option<String>,
    /// The time to show instead of the clock's
    #[cfg(test)]
    clock: Option<i64>,
}

impl RunningCommands {
    pub fn recover(&mut self, reader: &LogReader, through: u64) -> std::io::Result<()> {
        self.commands = Commands::recover(reader, through)?;
        Ok(())
    }

    /// `reference` is the short name of the background work this event starts.
    pub fn observe(&mut self, event: &EventEnvelope, reference: Option<&Reference>) {
        for (command, ending) in self.commands.observe(event) {
            let Some(at) = self.asked.iter().position(|id| *id == command.started) else {
                continue;
            };
            self.asked.remove(at);
            let told = match ending {
                Ending::Background => match reference {
                    Some(reference) => format!("Moved to background · job {}", reference.alias),
                    None => "Moved to background".to_string(),
                },
                Ending::Finished => "Already finished".to_string(),
                Ending::Stopped => "Already stopped".to_string(),
                Ending::Unknown => "Not moved, outcome unknown".to_string(),
            };
            self.note = Some(format!("{told}\n{}", clip(&command.summary, 56)));
        }
        if self.choice.is_some() && self.movable().next().is_none() {
            self.choice = None;
            self.closed = Some(match self.waiting() {
                [] => ALL_ENDED,
                _ => "Those are already being moved",
            });
        }
    }

    /// Something else took the keyboard, so no key is on its way to the list
    /// that closed.
    pub fn forget_closed_list(&mut self) {
        self.closed = None;
    }

    /// What to tell the person about a move they asked for, once.
    pub fn take_note(&mut self) -> Option<String> {
        self.note.take()
    }

    pub fn waiting(&self) -> &[Command] {
        self.commands.waiting()
    }

    /// Epoch milliseconds, to tell how long something has been waited for.
    pub fn now(&self) -> i64 {
        #[cfg(test)]
        if let Some(now) = self.clock {
            return now;
        }
        jiff::Timestamp::now().as_millisecond()
    }

    pub fn choice(&self) -> Option<&str> {
        self.choice.as_deref()
    }

    /// The conversation is over, and no outcome will come.
    pub fn abandon(&mut self) {
        let closed = self.choice.is_some().then_some(ALL_ENDED);
        *self = Self {
            closed,
            ..Self::default()
        };
    }

    fn movable(&self) -> impl DoubleEndedIterator<Item = &Command> {
        self.waiting().iter().filter(|command| !command.moving)
    }

    /// Select the neighbour of what is selected now. If that has ended, start
    /// from the end the person is moving away from.
    fn select_next(&mut self, down: bool) {
        let ids: Vec<&String> = self.movable().map(|command| &command.started).collect();
        let last = ids.len().saturating_sub(1);
        let at = match ids.iter().position(|id| Some(*id) == self.choice.as_ref()) {
            Some(at) if down => (at + 1).min(last),
            Some(at) => at.saturating_sub(1),
            None if down => 0,
            None => last,
        };
        self.choice = ids.get(at).map(|id| id.to_string());
    }
}

/// Take the keys that move a command or an expert. Before the modal route, which
/// forgets the modifiers and would type a `b`; after the authorization card,
/// which owns the keyboard while it is up. Returns whether the key was used.
pub(super) fn key(ui: &mut Ui, session: Option<&Session>, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let commands = &mut ui.domain.commands;
    if let Some(told) = commands.closed.take() {
        // Meant for the list, not for the draft or the turn.
        if matches!(key.code, KeyCode::Enter | KeyCode::Esc) {
            ack(ui, told);
            return true;
        }
    }
    let target = match (key.code, commands.choice.take()) {
        (KeyCode::Char('b'), None) if ctrl => {
            let mut movable = commands.movable().map(|command| command.started.clone());
            match (movable.next(), movable.next()) {
                (None, _) => return true,
                (Some(only), None) => only,
                (Some(first), Some(_)) => {
                    drop(movable);
                    commands.choice = Some(first);
                    return true;
                }
            }
        }
        (_, None) => return false,
        (KeyCode::Enter, Some(choice)) => choice,
        (KeyCode::Esc, Some(_)) => return true,
        (code, choice) => {
            commands.choice = choice;
            match code {
                KeyCode::Up => commands.select_next(false),
                KeyCode::Down => commands.select_next(true),
                // Interrupting, quitting and changing tabs work as ever.
                KeyCode::Char('c' | 'd') | KeyCode::PageUp | KeyCode::PageDown if ctrl => {
                    return false;
                }
                _ => {}
            }
            return true;
        }
    };
    if !commands.movable().any(|command| command.started == target) {
        ack(ui, "That has already ended");
        return true;
    }
    let asked = match session {
        Some(session) => session.move_to_background(&target),
        None => Err("no session to move it in".to_string()),
    };
    match asked {
        Ok(()) => {
            ui.domain.commands.commands.expect_move(&target);
            ui.domain.commands.asked.push(target);
        }
        Err(problem) => ack(ui, problem),
    }
    true
}

/// The rows of the running-status area, or none when nothing is waited for.
/// Never more than `height`, but always the selected one: what Enter would move
/// has to be on screen.
pub(super) fn lines(view: &dyn View, width: usize, height: usize) -> Vec<Line<'static>> {
    let commands = view.commands();
    let now = view.now();
    let elapsed = |command: &Command| {
        let ms = command.since.map(|since| (now - since).max(0) as u64);
        activity::elapsed(ms)
    };
    let mut words = match words(commands) {
        Some(words) => words,
        None => return Vec::new(),
    };
    if view.compacting() {
        words.push_str(", compacting");
    }
    let since = match commands {
        [only] => elapsed(only),
        _ => String::new(),
    };
    let head = activity::running(view, &words, &since);
    // While a card waits for an answer the keys are its own.
    let answering = view.pending_auth().is_some();
    let choice = view.command_choice().filter(|_| !answering);
    let selected = commands
        .iter()
        .position(|command| Some(command.started.as_str()) == choice);
    let hint = match commands {
        [only] if only.moving => Some(MOVING),
        _ if answering || choice.is_some() => None,
        _ if commands.iter().all(|command| command.moving) => None,
        _ => Some("Ctrl+B Move to background"),
    };
    let room = height.saturating_sub(1 + usize::from(hint.is_some()));
    let shown = match choice {
        Some(_) => LIST_ROWS.min(room).max(1),
        None => ROWS.min(room),
    };
    let mut lines = Vec::new();
    if choice.is_none() || height > 1 {
        lines.push(head);
    }
    // The window follows the selection.
    let first = selected.map_or(0, |at| (at + 1).saturating_sub(shown));
    let hidden = commands.len().saturating_sub(shown);
    let dim = Style::default().fg(DIM);
    for (at, command) in commands.iter().enumerate().skip(first).take(shown) {
        let mut suffix = match commands {
            [_] => String::new(), // said above
            _ if command.moving => format!(" · {MOVING}"),
            _ if command.kind == QUEUED => format!(" · queued {}", elapsed(command)),
            _ => format!(" · {}", elapsed(command)),
        };
        if hidden > 0 && at + 1 == first + shown {
            suffix.push_str(&format!("  (+{hidden})"));
        }
        let (mark, style) = if selected == Some(at) {
            let style = Style::default().fg(ACCENT).add_modifier(Modifier::BOLD);
            (" ▸ ", style)
        } else {
            (INDENT, Style::default().fg(FG))
        };
        let room = width.saturating_sub(lattice::wrap::str_cols(&suffix));
        lines.push(Line::from(vec![
            Span::styled(mark, style),
            Span::styled(clip(&command.summary, room), style),
            Span::styled(suffix, dim),
        ]));
    }
    lines.extend(hint.map(|hint| Line::from(Span::styled(format!("{INDENT}{hint}"), dim))));
    lines.truncate(height.max(1));
    lines
}

/// What is waited for, in a few words, or nothing.
fn words(commands: &[Command]) -> Option<String> {
    let queued = commands.iter().filter(|it| it.kind == QUEUED).count();
    if let [_] = commands {
        return Some(["Running", "Queued"][queued].to_string());
    }
    let count = |number: usize, one: &str| match number {
        0 => None,
        1 => Some(format!("1 {one}")),
        _ => Some(format!("{number} {one}s")),
    };
    let of = |kind| commands.iter().filter(|it| it.kind == kind).count();
    let experts = count(of(Kind::Expert { began: true }), "expert");
    // A bare number would be one of what is named before it.
    let waiting = match &experts {
        Some(_) if queued > 0 => Some(queued.to_string()),
        _ => count(queued, "expert"),
    };
    let running = [count(of(Kind::Command), "command"), experts];
    let running: Vec<String> = running.into_iter().flatten().collect();
    let parts = [
        (!running.is_empty()).then(|| format!("Running {}", running.join(" and "))),
        waiting.map(|experts| format!("{experts} queued")),
    ];
    let parts: Vec<String> = parts.into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// An expert that waits for others to be done
const QUEUED: Kind = Kind::Expert { began: false };
const ALL_ENDED: &str = "Those have already ended";
const INDENT: &str = "   ";
const MOVING: &str = "Moving to background…";
