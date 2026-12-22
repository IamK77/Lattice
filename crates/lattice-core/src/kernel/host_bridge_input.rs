//! The input of a component's process, written by a thread of its own. A pipe
//! that the component does not empty holds up only that thread, never the one
//! that has to cancel or stop the component.

use std::io::Write;
use std::process::ChildStdin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use serde_json::Value;

/// How many answers to `read` lines may wait for a component to take them. The
/// core reads no more of its lines until it does.
const MOST_ANSWERS: usize = 4;

#[derive(Clone)]
pub(super) struct Input {
    lines: mpsc::Sender<Line>,
    state: Arc<State>,
}

enum Line {
    Deliver(Value),
    Answer(Value),
    Control(Value),
    Close,
}

#[derive(Default)]
struct State {
    /// Nothing more will be written
    ended: AtomicBool,
    /// Deliveries asked for, and those that went into the pipe
    asked: AtomicUsize,
    delivered: AtomicUsize,
    /// Answers not written yet
    answers: AtomicUsize,
}

impl Input {
    pub(super) fn new(mut stdin: ChildStdin) -> Self {
        let (lines, queue) = mpsc::channel();
        let state = Arc::new(State::default());
        let seen = Arc::clone(&state);
        std::thread::spawn(move || {
            for line in queue {
                let (Line::Deliver(value) | Line::Answer(value) | Line::Control(value)) = &line
                else {
                    break;
                };
                // In one piece: the pipe has no buffer of its own.
                if stdin.write_all(format!("{value}\n").as_bytes()).is_err() {
                    break;
                }
                match line {
                    Line::Deliver(_) => seen.delivered.fetch_add(1, SeqCst),
                    Line::Answer(_) => seen.answers.fetch_sub(1, SeqCst),
                    _ => 0,
                };
            }
            seen.ended.store(true, SeqCst);
        });
        Self { lines, state }
    }

    pub(super) fn deliver(&self, line: Value) {
        self.state.asked.fetch_add(1, SeqCst);
        let _ = self.lines.send(Line::Deliver(line));
    }

    pub(super) fn control(&self, line: Value) {
        let _ = self.lines.send(Line::Control(line));
    }

    /// Waits while too many answers have not been taken.
    pub(super) fn answer(&self, line: Value) {
        self.state.answers.fetch_add(1, SeqCst);
        let _ = self.lines.send(Line::Answer(line));
        while self.is_open() && self.state.answers.load(SeqCst) >= MOST_ANSWERS {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub(super) fn is_open(&self) -> bool {
        !self.state.ended.load(SeqCst)
    }

    /// Whether a delivery could not be written, because the component closed its
    /// input or is gone.
    pub(super) fn lost_a_delivery(&self) -> bool {
        !self.is_open() && self.state.delivered.load(SeqCst) < self.state.asked.load(SeqCst)
    }

    /// Close the pipe after what is still to be written.
    pub(super) fn close(&self) {
        let _ = self.lines.send(Line::Close);
    }

    /// Wait for nothing any more: the component is dead.
    pub(super) fn abandon(&self) {
        self.state.ended.store(true, SeqCst);
        self.close();
    }

    #[cfg(test)]
    pub(super) fn is_stuck(&self) -> bool {
        self.state.answers.load(SeqCst) >= MOST_ANSWERS
    }
}
