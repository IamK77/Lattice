//! `/undo`: which point, what would happen, and the yes to it. The ledger and
//! the files are read on a thread, because they can lie on a slow disk.
use super::tabs::{Message, Navigation};
use super::Session;
use lattice::components::file_undo::UNDONE;
use lattice::undo::{self, DoneSince, Plan, Point, Request, What};
use lattice::view::{UndoPanel, UndoStage, UndoWay};
use lattice::{EventEnvelope, LogReader};
use ratatui::crossterm::event::KeyCode;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, TryRecvError};

#[cfg(test)]
#[path = "undo_controls/tests.rs"]
mod tests;

/// The words of a message that are kept to say which one it was.
const WORDS: usize = 60;

enum Read {
    /// With the ledger that this one branches from
    Points(std::io::Result<(Vec<Point>, Option<PathBuf>)>),
    /// With the newest turn that it knows of
    Plan(std::io::Result<(Plan, u64)>),
}

pub(super) enum Outcome {
    /// For the common panel controls, which close and scroll
    Unhandled,
    Consumed,
    /// For whoever keeps the conversations
    Navigate(Navigation),
}

#[derive(Default)]
pub(super) struct UndoControls {
    panel: UndoPanel,
    log: Option<LogReader>,
    is_main: bool,
    /// The newest turn that the plan on the page knows of
    known: u64,
    /// What to say when the points are there
    notice: Option<String>,
    /// Where the conversation goes when the files have gone back
    next: Option<Navigation>,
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

    pub fn open(&mut self, log: LogReader, is_main: bool) {
        if matches!(self.panel.stage, UndoStage::Working) {
            return;
        }
        self.panel = UndoPanel::default();
        self.log = Some(log.clone());
        self.is_main = is_main;
        self.panel.only_files = match log.path().is_some_and(|path| path.is_dir()) {
            _ if !is_main => Some("In a side conversation only files can go back."),
            false => Some(
                "This conversation is kept in one file, as older ones are. It cannot go back \
                 itself.",
            ),
            true => None,
        };
        self.next = None;
        self.read(move || {
            let from = match is_main {
                true => undo::came_from(&log),
                false => Ok(None),
            };
            Read::Points(from.and_then(|from| Ok((undo::points(&log)?, from))))
        });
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
                let (points, from) = points.map_err(|error| error.to_string())?;
                self.panel.points = points;
                self.panel.from = from;
                self.panel.problem = self.notice.take();
                self.panel.stage = UndoStage::Choosing;
                Ok(())
            }
            Read::Plan(plan) => {
                let (plan, known) = plan.map_err(|error| error.to_string())?;
                self.known = known;
                self.panel.ways = self.ways(&plan);
                self.panel.way = 0;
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
            self.next = None;
            self.panel.stage = UndoStage::Choosing;
            self.panel.problem = Some(format!(
                "It is not known which files went back: {why}. Look at them before you go on"
            ));
        }
    }

    fn ways(&self, plan: &Plan) -> Vec<UndoWay> {
        let point = self.panel.points.get(self.panel.selected);
        let is_said = point.is_some_and(|point| matches!(point.what, What::Said { .. }));
        let talk = is_said && self.panel.only_files.is_none();
        match (talk, !plan.changes_something()) {
            (true, false) => vec![UndoWay::Both, UndoWay::Conversation, UndoWay::Files],
            (true, true) => vec![UndoWay::Conversation],
            (false, false) => vec![UndoWay::Files],
            (false, true) => vec![],
        }
    }

    /// The end of what was asked for.
    pub fn observe(&mut self, event: &EventEnvelope) {
        let is_waiting = matches!(self.panel.stage, UndoStage::Working);
        if is_waiting && event.event_type == UNDONE && event.payload["request"] == self.request {
            self.panel.stage = UndoStage::Done(event.payload.clone());
            if event.payload.get("error").is_some() {
                self.next = None;
            }
            if let Some(Navigation::Branch { done_since, .. }) = &mut self.next {
                let files = event.payload["files"].as_array().into_iter().flatten();
                let stayed = files.filter(|file| file["done"] != true);
                let stayed = stayed.filter_map(|file| file["path"].as_str());
                done_since.add(DoneSince {
                    files: stayed.map(PathBuf::from).collect(),
                    ..Default::default()
                });
            }
        }
    }

    /// Where the conversation goes now that the files have gone back. Once.
    pub fn next(&mut self) -> Option<Navigation> {
        let is_done = matches!(self.panel.stage, UndoStage::Done(_));
        self.next.take_if(|_| is_done)
    }

    /// The newest turn that the plan knew of, which was agreed to.
    pub fn known(&self) -> u64 {
        self.known
    }

    /// What went wrong with the last request, for whoever has closed the page.
    pub fn trouble(&self) -> Option<String> {
        match &self.panel.stage {
            UndoStage::Done(done) => {
                let error = done["error"].as_str()?;
                Some(format!("Nothing went back: {error}"))
            }
            _ => self.panel.problem.clone(),
        }
    }

    /// The message that will be in the input of the next conversation.
    pub fn draft(&self) -> Option<&Message> {
        match &self.next {
            Some(Navigation::Branch { draft, .. }) => Some(draft),
            _ => None,
        }
    }

    /// What became of the files, for the conversation that goes on.
    pub fn result(&self) -> Option<Value> {
        match &self.panel.stage {
            UndoStage::Done(done) => Some(done.clone()),
            _ => None,
        }
    }

    /// This conversation goes on from `from`.
    pub fn arrive(&mut self, from: PathBuf, files: Option<Value>, done_since: DoneSince) {
        self.panel = UndoPanel {
            stage: UndoStage::Arrived { files, done_since },
            from: Some(from),
            ..Default::default()
        };
    }

    /// Whether the page is there that nobody asked for. It must not keep what is
    /// typed: the message is in the input, and one goes on with that.
    pub fn has_arrived(&self) -> bool {
        matches!(self.panel.stage, UndoStage::Arrived { .. })
    }

    /// To the conversation that this one goes on from.
    pub fn way_back(&self) -> Option<Navigation> {
        let is_there = self.has_arrived() || matches!(self.panel.stage, UndoStage::Choosing);
        let from = self.panel.from.clone().filter(|_| is_there);
        from.map(Navigation::Main)
    }

    /// `occupied` is why nothing can go back now.
    pub fn key(
        &mut self,
        key: KeyCode,
        session: Option<&Session>,
        occupied: Option<&str>,
    ) -> Outcome {
        let scrolls = matches!(key, KeyCode::PageUp | KeyCode::PageDown);
        let ways = self.panel.ways.len();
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
            (UndoStage::Confirming(_), KeyCode::Right | KeyCode::Tab) if ways > 0 => {
                self.panel.way = (self.panel.way + 1) % ways;
            }
            (UndoStage::Confirming(_), KeyCode::Left | KeyCode::BackTab) if ways > 0 => {
                self.panel.way = (self.panel.way + ways - 1) % ways;
            }
            // Not Enter, which chose the point: held down, it would be the yes to
            // a page that nobody has seen
            (UndoStage::Confirming(plan), KeyCode::Char('y')) => {
                let Some(way) = self.panel.chosen_way() else {
                    return Outcome::Consumed;
                };
                if let Some(why) = occupied {
                    self.panel.problem = Some(format!("Not now: {why}"));
                    return Outcome::Consumed;
                }
                // The conversation can go back without it
                if let Some(why) = self
                    .gone
                    .as_deref()
                    .filter(|_| way != UndoWay::Conversation)
                {
                    self.panel.problem = Some(format!("Not now: {why}"));
                    return Outcome::Consumed;
                }
                let newest = self.log.as_ref().map(undo::newest_turn);
                if !matches!(newest, Some(Ok(newest)) if newest <= self.known) {
                    // A timer, for one, may have begun a turn that ended already
                    let why = "Something else was done since then. Look at it again";
                    self.look_again(why);
                    return Outcome::Consumed;
                }
                self.panel.problem = None;
                self.next = None;
                let branch = self.branch(plan, way);
                match way {
                    UndoWay::Conversation => return Outcome::Navigate(branch),
                    UndoWay::Both => {
                        self.next = Some(branch);
                        return Outcome::Navigate(Navigation::Undo);
                    }
                    UndoWay::Files => {
                        let session = session.ok_or("There is no live session".to_string());
                        self.panel.problem = session.and_then(|session| self.ask(session)).err();
                    }
                }
            }
            (_, KeyCode::Esc) => return Outcome::Unhandled,
            (UndoStage::Arrived { .. }, KeyCode::Enter) => return Outcome::Unhandled,
            _ if scrolls => return Outcome::Unhandled,
            _ => {}
        }
        Outcome::Consumed
    }

    /// To a conversation that ends before the point that is chosen.
    fn branch(&self, plan: &Plan, way: UndoWay) -> Navigation {
        let point = &self.panel.points[self.panel.selected];
        let draft = match &point.what {
            What::Said { text, images } => Message {
                text: text.clone(),
                images: images.clone(),
            },
            What::Undone { .. } => Message::default(),
        };
        Navigation::Branch {
            through: point.seq - 1,
            draft,
            // Those that go back are as the model knows them
            done_since: plan.done_since(way == UndoWay::Both, None),
        }
    }

    /// From the beginning, because the page is out of date.
    fn look_again(&mut self, why: &str) {
        if let Some(log) = self.log.clone() {
            self.open(log, self.is_main);
            self.notice = Some(why.to_string());
        }
    }

    fn look(&mut self) {
        let point = self.panel.points.get(self.panel.selected);
        if let (Some(point), Some(log)) = (point, self.log.clone()) {
            let since = point.seq;
            self.panel.problem = None;
            self.panel.stage = UndoStage::Looking;
            self.read(move || {
                // First, so that nothing falls between the two
                let known = undo::newest_turn(&log);
                Read::Plan(known.and_then(|known| Ok((undo::plan(&log, since)?, known))))
            });
        }
    }

    /// Take back the files that were confirmed.
    pub fn ask(&mut self, session: &Session) -> Result<(), String> {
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
        session.take_back(&request)?;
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
