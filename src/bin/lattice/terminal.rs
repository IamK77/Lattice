//! The terminal a person sits at, whatever standard input and output are.
//!
//! What has to be read before an answer goes there too, and not to an output
//! that somebody may have sent elsewhere.

use lattice::view::printable;
use lattice::CancellationToken;

pub(super) use imp::{clears, interrupts, Terminal};

#[cfg(unix)]
mod imp {
    use std::fs::File;
    use std::io::{ErrorKind, Read, Write};
    use std::os::fd::AsRawFd;
    use std::path::PathBuf;
    use std::sync::{Mutex, Once};

    use super::CancellationToken;

    pub(crate) struct Terminal(File);

    const NO_TERMINAL: &str = "this needs a terminal, because it asks you before it goes on";

    impl Terminal {
        pub fn open() -> Result<Self, String> {
            let mut open = std::fs::OpenOptions::new();
            let file = open.read(true).write(true).open("/dev/tty");
            let file = file.map_err(|_| NO_TERMINAL)?;
            // A command that the model runs has the person's terminal as well,
            // but it runs behind it: a question from there would only hang
            let in_front = unsafe { libc::tcgetpgrp(file.as_raw_fd()) == libc::getpgrp() };
            if !in_front {
                return Err(NO_TERMINAL.into());
            }
            Ok(Self(file))
        }

        /// In columns, as it is now.
        pub fn width(&self) -> usize {
            let mut size: libc::winsize = unsafe { std::mem::zeroed() };
            let known = unsafe { libc::ioctl(self.0.as_raw_fd(), libc::TIOCGWINSZ, &mut size) };
            match (known, size.ws_col) {
                (0, 1..) => size.ws_col.into(),
                _ => 80,
            }
        }

        pub fn say(&mut self, text: &str) -> Result<(), String> {
            let written = self.0.write_all(text.as_bytes());
            written.map_err(|error| format!("cannot write to the terminal: {error}"))
        }

        /// Whether the answer is yes. What was typed before the question is no
        /// answer to it.
        pub fn agrees(&mut self, question: &str) -> Result<bool, String> {
            unsafe { libc::tcflush(self.0.as_raw_fd(), libc::TCIFLUSH) };
            self.say(&format!("\n{question} [y/N] "))?;
            let mut line = [0; 64];
            let read = loop {
                match self.0.read(&mut line) {
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    read => break read,
                }
            };
            let read = read.map_err(|error| format!("cannot read the answer: {error}"))?;
            let answer = String::from_utf8_lossy(&line[..read]);
            let answer = answer.trim().to_ascii_lowercase();
            Ok(["y", "yes"].contains(&answer.as_str()))
        }
    }

    /// What Ctrl-C has to end first. It is in a group of its own, so the terminal
    /// does not reach it.
    static RUNNING: Mutex<Option<CancellationToken>> = Mutex::new(None);

    /// What Ctrl-C takes away when it ends Lattice.
    static WAITING: Mutex<Option<PathBuf>> = Mutex::new(None);

    pub(crate) struct Clears;

    impl Drop for Clears {
        fn drop(&mut self) {
            *WAITING.lock().unwrap_or_else(|error| error.into_inner()) = None;
        }
    }

    /// Until the result is dropped, Ctrl-C at a question also takes this folder
    /// away. It is one that waits for the answer.
    pub(crate) fn clears(folder: PathBuf) -> Clears {
        *WAITING.lock().unwrap_or_else(|error| error.into_inner()) = Some(folder);
        Clears
    }

    pub(crate) struct Interruptible;

    impl Drop for Interruptible {
        fn drop(&mut self) {
            *RUNNING.lock().unwrap_or_else(|error| error.into_inner()) = None;
        }
    }

    /// Until the result is dropped, Ctrl-C cancels this. Otherwise it ends
    /// Lattice.
    pub(crate) fn interrupts(cancel: &CancellationToken) -> Interruptible {
        static LISTEN: Once = Once::new();
        LISTEN.call_once(|| {
            let _ = ctrlc::set_handler(|| {
                let running = RUNNING.lock().unwrap_or_else(|error| error.into_inner());
                match &*running {
                    Some(running) => running.cancel(),
                    None => {
                        let waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(folder) = &*waiting {
                            let _ = std::fs::remove_dir_all(folder);
                        }
                        std::process::exit(130)
                    }
                }
            });
        });
        *RUNNING.lock().unwrap_or_else(|error| error.into_inner()) = Some(cancel.clone());
        Interruptible
    }
}

#[cfg(not(unix))]
mod imp {
    use super::CancellationToken;

    pub(crate) struct Terminal;

    impl Terminal {
        pub fn open() -> Result<Self, String> {
            Err("this needs a terminal of a Unix system".into())
        }
        pub fn width(&self) -> usize {
            80
        }
        pub fn say(&mut self, _: &str) -> Result<(), String> {
            Ok(())
        }
        pub fn agrees(&mut self, _: &str) -> Result<bool, String> {
            Ok(false)
        }
    }

    pub(crate) fn interrupts(_: &CancellationToken) {}

    pub(crate) fn clears(_: std::path::PathBuf) {}
}

/// One word as a shell would need it, so that its ends can be seen.
pub(super) fn quoted(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_./:-=+@%,".contains(c);
    match !word.is_empty() && word.chars().all(plain) {
        true => word.into(),
        false => {
            // In one line, so that no part of it looks like one of ours
            let word = printable(&word.replace('\'', r"'\''")).replace('\n', r"\u{a}");
            format!("'{word}'")
        }
    }
}

/// Somebody else's text, which must not pass for ours. The lines are broken here and not by the terminal, which would go on without
/// a bar.
pub(super) fn barred(text: &str, width: usize) -> String {
    const BAR: &str = "    | ";
    let room = width.saturating_sub(BAR.len() + 1).max(20);
    let mut shown = String::new();
    for line in text.split('\n') {
        shown += BAR;
        let mut used = 0;
        let mut rest = line.chars().peekable();
        while let Some(c) = rest.next() {
            // The selector takes no place, and makes the symbol before it wide
            let columns = match (c, rest.peek()) {
                ('\u{fe0f}', _) => 0,
                (c, Some('\u{fe0f}')) => 1 + lattice::wrap::char_cols(c),
                (c, _) => lattice::wrap::char_cols(c),
            };
            if used + columns > room {
                shown.push('\n');
                shown += BAR;
                used = 0;
            }
            shown.push(c);
            used += columns;
        }
        shown.push('\n');
    }
    shown
}
