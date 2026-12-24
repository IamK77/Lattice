//! `/undo`: which point, what would happen, and the yes to it. The ledger and
//! the files are read on a thread, because they can lie on a slow disk.
use super::Session;
use lattice::components::file_undo::UNDONE;
use lattice::undo::{self, Plan, Point, Request, What};
use lattice::view::{UndoPanel, UndoStage};
use lattice::{EventEnvelope, LogReader};
use ratatui::crossterm::event::KeyCode;
use std::sync::mpsc::{channel, Receiver, TryRecvError};

#[cfg(test)]
#[path = "undo_controls/tests.rs"]
mod tests;

/// The words of a message that are kept to say which one it was.
const WORDS: usize = 60;

enum Read {
    Points(std::io::Result<Vec<Point>>),
    Plan(std::io::Result<Plan>),
}

#[derive(Default)]
pub(super) struct UndoControls {
    panel: UndoPanel,
    log: Option<LogReader>,
    reading: Option<Receiver<Read>>,
    /// Why nothing can be taken back any more
    gone: Option<String>,
    /// The name of the last request, whose end is waited for
    request: String,
    requests: usize,
}

impl UndoControls {
    pub fn display(&self) -> &UndoPanel {
        &self.panel
    }

    pub fn open(&mut self, log: LogReader) {
        if matches!(self.panel.stage, UndoStage::Working) {
            return;
        }
        self.panel = UndoPanel::default();
        self.log = Some(log.clone());
        self.read(move || Read::Points(undo::points(&log)));
    }

    fn read(&mut self, read: impl FnOnce() -> Read + Send + 'static) {
        let (sender, receiver) = channel();
        self.reading = Some(receiver);
        // Whoever does not wait for it any more has dropped the other end
        std::thread::spawn(move || drop(sender.send(read())));
    }

    /// Whether something has been read since the last time.
    pub fn poll(&mut self) -> bool {
        let Some(reading) = &self.reading else {
            return false;
        };
        let read = match reading.try_recv() {
            Ok(read) => Ok(read),
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Err("reading stopped without a result".to_string()),
        };
        self.reading = None;
        self.panel.problem = None;
        let read = read.and_then(|read| match read {
            Read::Points(points) => {
                self.panel.points = points.map_err(|error| error.to_string())?;
                self.panel.stage = UndoStage::Choosing;
                Ok(())
            }
            Read::Plan(plan) => {
                let plan = plan.map_err(|error| error.to_string())?;
                self.panel.stage = UndoStage::Confirming(plan);
                Ok(())
            }
        });
        if let Err(problem) = read {
            self.panel.stage = UndoStage::Choosing;
            self.panel.problem = Some(problem);
        }
        true
    }

    /// Files go back at the moment. Whatever begins now would meet them half way.
    pub fn is_working(&self) -> bool {
        matches!(self.panel.stage, UndoStage::Working)
    }

    /// Nobody will say any more what became of it.
    pub fn give_up(&mut self, why: &str) {
        self.gone = Some(why.to_string());
        if self.is_working() {
            self.panel.stage = UndoStage::Choosing;
            self.panel.problem = Some(format!(
                "It is not known which files went back: {why}. Look at them before you go on"
            ));
        }
    }

    /// The end of what was asked for.
    pub fn observe(&mut self, event: &EventEnvelope) {
        let is_waiting = matches!(self.panel.stage, UndoStage::Working);
        if is_waiting && event.event_type == UNDONE && event.payload["request"] == self.request {
            self.panel.stage = UndoStage::Done(event.payload.clone());
        }
    }

    /// False leaves closing and scrolling to the common panel controls.
    /// `occupied` is why nothing can be taken back now.
    pub fn key(&mut self, key: KeyCode, session: Option<&Session>, occupied: Option<&str>) -> bool {
        let scrolls = matches!(key, KeyCode::PageUp | KeyCode::PageDown);
        match (&self.panel.stage, key) {
            (UndoStage::Choosing, KeyCode::Up) => {
                self.panel.selected = self.panel.selected.saturating_sub(1);
            }
            (UndoStage::Choosing, KeyCode::Down) => {
                let last = self.panel.points.len().saturating_sub(1);
                self.panel.selected = (self.panel.selected + 1).min(last);
            }
            (UndoStage::Choosing, KeyCode::Enter) => self.look(),
            (UndoStage::Looking | UndoStage::Confirming(_), KeyCode::Esc) => {
                self.reading = None;
                self.panel.problem = None;
                self.panel.stage = UndoStage::Choosing;
            }
            // Not Enter, which chose the point: held down, it would be the yes to
            // a page that nobody has seen
            (UndoStage::Confirming(plan), KeyCode::Char('y')) if plan.changes_something() => {
                self.panel.problem = match self.gone.as_deref().or(occupied) {
                    Some(why) => Some(format!("Not now: {why}")),
                    None => self.ask(session).err(),
                };
            }
            (_, KeyCode::Esc) => return false,
            _ => return !scrolls,
        }
        true
    }

    fn look(&mut self) {
        let point = self.panel.points.get(self.panel.selected);
        if let (Some(point), Some(log)) = (point, self.log.clone()) {
            let since = point.seq;
            self.panel.problem = None;
            self.panel.stage = UndoStage::Looking;
            self.read(move || Read::Plan(undo::plan(&log, since)));
        }
    }

    fn ask(&mut self, session: Option<&Session>) -> Result<(), String> {
        let UndoStage::Confirming(plan) = &self.panel.stage else {
            return Ok(());
        };
        let point = &self.panel.points[self.panel.selected];
        self.requests += 1;
        let request = Request {
            request: format!("undo-{}-{}", std::process::id(), self.requests),
            since: point.seq,
            is_undo: matches!(point.what, What::Undone { .. }),
            before: words(&point.what),
            files: plan.back.clone(),
            directories: plan.directories.clone(),
        };
        session
            .ok_or("There is no live session")?
            .take_back(&request)?;
        self.request = request.request;
        self.panel.stage = UndoStage::Working;
        Ok(())
    }
}

/// How a point is named where there is no room for all of it.
pub(super) fn words(what: &What) -> String {
    let text = match what {
        What::Said { text, .. } => text.split_whitespace().collect::<Vec<_>>().join(" "),
        What::Undone { before } => format!("Undo: {before}"),
    };
    if text.is_empty() {
        return "a message without text".to_string();
    }
    match text.char_indices().nth(WORDS) {
        Some((end, _)) => format!("{}\u{2026}", text[..end].trim_end()),
        None => text,
    }
}
