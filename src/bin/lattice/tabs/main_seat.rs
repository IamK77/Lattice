//! Going on with another main conversation: a branch of the one on screen, or
//! one that is already there.
//!
//! The new one is opened first, on a thread, while the old one stays as it is.
//! Only when it is ready does it take the seat, and the old one is closed as at
//! the end of the program, with its side conversations.
use super::*;
use crate::terminal_host::startup;
use lattice::contracts::document::{DocRef, Shelves};

/// The main conversation to go on with.
enum Target {
    /// A new one that shares the events of the current one up to a number
    Branch {
        from: PathBuf,
        through: u64,
        /// Where the images of its messages are
        shelves: Shelves,
    },
    Existing(PathBuf),
}

pub(super) struct Switching {
    receiver: std::sync::mpsc::Receiver<Result<Opened, String>>,
}

/// If it is dropped before it has taken the seat, nobody has seen it: it is
/// closed, and removed if it was made for this.
struct Opened {
    /// Always there until it is taken
    ready: Option<launch::Ready>,
    ledger: PathBuf,
    /// For the input
    draft: Message,
    made: bool,
}

impl Drop for Opened {
    fn drop(&mut self) {
        if let Some(ready) = self.ready.take() {
            drop(ready);
            if self.made {
                remove(&self.ledger);
            }
        }
    }
}

fn remove(ledger: &Path) {
    if let Err(error) = lattice::EventLog::remove(ledger) {
        eprintln!("could not remove the unused {}: {error}", ledger.display());
    }
}

/// Close a conversation that nobody looks at any more, and note it in the index.
fn close(sides: Vec<Session>, main: Session, ledger: &Path) {
    for session in sides {
        if let Err(error) = session.finish_shutdown() {
            eprintln!("could not close a side conversation: {error}");
        }
    }
    let closed = main.finish_shutdown().and_then(|closed| {
        let entry = lattice::ledgers::summarize_reader(ledger, &closed.log.reader());
        match entry.map_err(|error| error.to_string())? {
            Some(entry) => lattice::ledgers::note_entry(&startup::home(), &entry)
                .map_err(|error| error.to_string()),
            None => Ok(()),
        }
    });
    if let Err(error) = closed {
        eprintln!("could not close {}: {error}", ledger.display());
    }
}

/// Why a conversation cannot be left now, or what it did be taken back.
pub(crate) fn occupied(ui: &Ui) -> Option<&'static str> {
    let domain = &ui.domain;
    if domain.authorizations.next().is_some() {
        Some("a question waits for your answer")
    } else if domain.turns.waiting() {
        Some("it waits for work in the background")
    } else if domain.turns.busy() || ui.compacting() || ui.experts.is_waiting() {
        Some("it is still at work")
    } else if domain
        .background
        .rows()
        .iter()
        .any(|row| matches!(row.kind, "command" | "expert"))
    {
        Some("commands or experts work in the background")
    } else {
        None
    }
}

impl<'a> Tabs<'a> {
    pub(super) fn branch(
        &mut self,
        active: &Ui,
        through: u64,
        draft: Message,
    ) -> Result<(), String> {
        let shelves = self.seats[0].session.get().log_reader().shelves();
        let target = Target::Branch {
            from: self.ledger.clone(),
            through,
            shelves: shelves.ok_or("This conversation is not on disk")?,
        };
        self.switch(active, target, draft)
    }

    pub(super) fn go_to(&mut self, active: &Ui, ledger: PathBuf) -> Result<(), String> {
        if ledger == self.ledger {
            return Err("This is the conversation you are in".into());
        }
        self.switch(active, Target::Existing(ledger), Message::default())
    }

    fn switch(&mut self, active: &Ui, target: Target, draft: Message) -> Result<(), String> {
        if self.pending.is_some() || !self.restore_queue.is_empty() || self.switching.is_some() {
            return Err("A conversation is still opening".into());
        }
        if matches!(self.seats[0].session, SeatSession::Main(_)) {
            return Err("This program cannot change its main conversation".into());
        }
        self.free(active)?;
        let main = self.seats[0].ui.as_ref().unwrap_or(active);
        let start = launch::Start {
            // What the person uses now, not what the other conversation used.
            cfg: self.config_for(main),
            path: PathBuf::new(),
            experts: match self.host_services {
                true => startup::experts_dir(),
                false => main.domain.expert_dir.clone(),
            },
            foreign: None,
            workspace: main.workspace.clone(),
            files: main.files.clone(),
            bar: main.bar.clone(),
            host_services: self.host_services,
        };
        // The other conversation may be one that is just being closed.
        let closing = std::mem::take(&mut self.closing);
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("main-startup".into())
            .spawn(move || {
                for close in closing {
                    let _ = close.join();
                }
                // Whoever no longer waits for it drops it.
                let _ = sender.send(open(target, draft, start));
            })
            .map_err(|error| error.to_string())?;
        self.workers.push(worker);
        self.switching = Some(Switching { receiver });
        Ok(())
    }

    /// An error with the reason if one of the conversations cannot be left now.
    fn free(&self, active: &Ui) -> Result<(), String> {
        for (index, seat) in self.seats.iter().enumerate() {
            // What is typed in the one on screen goes along.
            let unsent = seat.ui.as_ref().is_some_and(|ui| {
                let text = ui.draft.editor().text();
                !text.trim().is_empty()
            });
            let unsent = unsent.then_some("it has text that you have not sent");
            let why = occupied(seat.ui.as_ref().unwrap_or(active)).or(unsent);
            if let Some(why) = why {
                let which = match self.seats.len() {
                    1 => "this conversation".to_string(),
                    _ => format!("tab {}", tab_name(index)),
                };
                return Err(format!("Cannot leave {which}: {why}"));
            }
        }
        Ok(())
    }

    pub(super) fn poll_switch(&mut self, active: &mut Ui) -> bool {
        use std::sync::mpsc::TryRecvError;
        let Some(switching) = self.switching.take() else {
            return false;
        };
        let opened = match switching.receiver.try_recv() {
            Ok(opened) => opened,
            Err(TryRecvError::Empty) => {
                self.switching = Some(switching);
                return false;
            }
            Err(TryRecvError::Disconnected) => Err("it stopped without a result".into()),
        };
        self.admit_switch(active, opened);
        true
    }

    fn admit_switch(&mut self, active: &mut Ui, opened: Result<Opened, String>) {
        let mut opened = match opened {
            Ok(opened) => opened,
            Err(error) => {
                active.flash = Some(format!("Could not open the other conversation: {error}"));
                return;
            }
        };
        // Something may have begun since it was asked for.
        if let Err(problem) = self.free(active) {
            self.closing.push(std::thread::spawn(move || drop(opened)));
            active.flash = Some(problem);
            return;
        }
        let ready = opened.ready.take().expect("nobody has taken it yet");
        let ledger = std::mem::take(&mut opened.ledger);
        let mut draft = std::mem::take(&mut opened.draft);
        // Typed while it was being opened. It belongs to the person, not to the
        // conversation they leave.
        let (typed, images) = active.draft.submit();
        let images = active.draft.take_images(&images);
        if !typed.trim().is_empty() || !images.is_empty() {
            if !draft.text.is_empty() {
                draft.text.push_str("\n\n");
            }
            draft.text.push_str(&typed);
        }
        let from = active.documents.take().unwrap_or_default();
        let brought = bring_images(&Shelves::from(&*from), &ledger, &images);
        if brought.is_ok() {
            draft.images.extend(images);
        }
        let mut old = std::mem::replace(&mut self.seats, vec![ready.seat()]);
        let left = std::mem::replace(&mut self.ledger, ledger);
        self.active = 0;
        *active = self.seats[0].ui.take().expect("a new seat has its screen");
        let sides: Vec<Session> = old
            .iter_mut()
            .skip(1)
            .filter_map(|seat| seat.session.take())
            .chain(self.retired.drain(..))
            .collect();
        let main = old[0]
            .session
            .take()
            .expect("checked when it was asked for");
        for session in sides.iter().chain([&main]) {
            session.request_shutdown();
        }
        self.closing
            .push(std::thread::spawn(move || close(sides, main, &left)));

        self.directory = side_directory(&self.ledger);
        self.records.clear();
        self.restore_error = None;
        self.focus_epoch = self.focus_epoch.wrapping_add(1);
        self.arrivals += 1;
        self.restore_sides(active);
        active
            .draft
            .compose(&draft.text, std::mem::take(&mut draft.images));
        if let Err(error) = brought {
            active.flash = Some(format!("Cannot take the images along: {error}"));
        }
    }
}

/// Images lie with the documents of the conversation they were put in, which can
/// be one that this one shares events with.
fn bring_images(from: &Shelves, ledger: &Path, images: &[Value]) -> std::io::Result<()> {
    let to = lattice::contracts::document::documents_dir(ledger);
    for image in images {
        let file = DocRef::of(image).filter(|image| safe_filename(&image.file));
        let file = file.ok_or_else(|| std::io::Error::other("an image without a file"))?;
        std::fs::create_dir_all(&to)?;
        std::fs::copy(from.find(&file), to.join(&file.file))?;
    }
    Ok(())
}

fn open(target: Target, draft: Message, mut start: launch::Start) -> Result<Opened, String> {
    let (ledger, shelves) = match target {
        Target::Existing(ledger) => {
            // Starting a session would make one that is not there.
            std::fs::metadata(&ledger).map_err(|error| error.to_string())?;
            (ledger, None)
        }
        Target::Branch {
            from,
            through,
            shelves,
        } => {
            let (ledger, stream) =
                startup::new_branch(&startup::home()).map_err(|error| error.to_string())?;
            if through > 0 {
                lattice::EventLog::fork(&from, through, &ledger, &stream)
            } else {
                lattice::EventLog::initialize_segmented(&ledger, &stream)
            }
            .map_err(|error| error.to_string())?;
            (ledger, Some(shelves))
        }
    };
    let made = shelves.is_some();
    start.path.clone_from(&ledger);
    let ready = shelves
        .map_or(Ok(()), |from| bring_images(&from, &ledger, &draft.images))
        .map_err(|error| format!("cannot take the images along: {error}"))
        .and_then(|()| {
            start.run(None, |ui| {
                ui.tick = crate::terminal_host::SETTLED_TICK * 2;
                ui.browsing.pin();
            })
        });
    match ready {
        Ok(ready) => Ok(Opened {
            ready: Some(ready),
            ledger,
            draft,
            made,
        }),
        Err(error) => {
            if made {
                remove(&ledger);
            }
            Err(error)
        }
    }
}

#[cfg(test)]
#[path = "main_seat/tests.rs"]
mod tests;
