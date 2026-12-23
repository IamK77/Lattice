//! Standard output and standard error, each written by a thread of its own.
//!
//! Whoever reads them may be slow, may have stopped reading, or may be gone.
//! None of that may keep the run from noticing a signal, and a note that nobody
//! reads is no reason to fail.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

use super::{signals, TICK};

/// How long what is already said may take to be read, once nothing else is
/// waited for.
const LAST_WORDS: Duration = Duration::from_secs(2);

pub(super) struct Pipe {
    said: Option<Sender<String>>,
    done: Receiver<()>,
    gone: Arc<AtomicBool>,
}

impl Pipe {
    pub fn to(mut target: impl Write + Send + 'static) -> Self {
        let (said, saying) = mpsc::channel::<String>();
        let (end, done) = mpsc::channel();
        let gone = Arc::new(AtomicBool::new(false));
        let noticed = Arc::clone(&gone);
        std::thread::spawn(move || {
            for text in saying {
                let written = target.write_all(text.as_bytes());
                if written.and_then(|()| target.flush()).is_err() {
                    noticed.store(true, Ordering::Relaxed);
                    break;
                }
            }
            let _ = end.send(());
        });
        Self {
            said: Some(said),
            done,
            gone,
        }
    }

    pub fn say(&self, text: String) {
        if let Some(said) = &self.said {
            let _ = said.send(text);
        }
    }

    /// Nobody can read this any more.
    pub fn gone(&self) -> bool {
        self.gone.load(Ordering::Relaxed)
    }

    /// Wait until everything is written, and tell whether it was. A slow reader
    /// is waited for, but not after a signal.
    pub fn close(self) -> bool {
        self.close_unless(|| signals::received().is_some())
    }

    /// Wait a moment for what is still to be written. Notes that nobody reads
    /// are no reason to stay.
    pub fn leave(self) {
        self.close_unless(|| true);
    }

    fn close_unless(mut self, stopped: impl Fn() -> bool) -> bool {
        self.said = None;
        let mut left = LAST_WORDS;
        loop {
            match self.done.recv_timeout(TICK) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => return !self.gone(),
                Err(RecvTimeoutError::Timeout) if stopped() => {
                    left = left.saturating_sub(TICK);
                    if left.is_zero() {
                        return false;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

/// Text from somewhere else on one line of a log, which may give a meaning to
/// line breaks and control characters.
pub(super) fn one_line(text: &str, most: usize) -> String {
    let mut line: String = text
        .chars()
        .take(most)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if text.chars().nth(most).is_some() {
        line.push('…');
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hands on each write, and waits until somebody takes it.
    struct Slow(mpsc::SyncSender<Vec<u8>>);
    impl Write for Slow {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            match self.0.send(bytes.to_vec()) {
                Ok(()) => Ok(bytes.len()),
                Err(_) => Err(std::io::ErrorKind::BrokenPipe.into()),
            }
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_reader_that_does_not_read_holds_up_nobody_who_was_told_to_stop() {
        let (write, _read) = mpsc::sync_channel(0);
        let pipe = Pipe::to(Slow(write));
        for _ in 0..1000 {
            pipe.say("line\n".into());
        }
        assert!(!pipe.gone(), "slow is not gone");
        assert!(!pipe.close_unless(|| true));
    }

    #[test]
    fn a_slow_reader_gets_everything_and_a_gone_one_is_noticed() {
        let (write, read) = mpsc::sync_channel(0);
        let pipe = Pipe::to(Slow(write));
        pipe.say("one ".into());
        pipe.say("two".into());
        let reader = std::thread::spawn(move || {
            std::thread::sleep(TICK * 3);
            read.iter().flatten().collect::<Vec<u8>>()
        });
        assert!(pipe.close_unless(|| false));
        assert_eq!(reader.join().unwrap(), b"one two");

        let (write, read) = mpsc::sync_channel(0);
        drop(read);
        let pipe = Pipe::to(Slow(write));
        pipe.say("one".into());
        assert!(!pipe.close_unless(|| false));
    }
}
