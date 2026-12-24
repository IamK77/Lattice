//! What a run writes to standard output: the result and nothing else.

use lattice::EventEnvelope;
use serde_json::{json, Value};

use super::args::Format;
use super::pipes::Pipe;

/// How a run went, for the program that started it. Written once, at the end.
pub(super) struct Report {
    pub outcome: Outcome,
    /// The answer. With any other outcome than `Completed` it is a part at most.
    pub text: Option<String>,
    /// Why there is no complete answer
    pub problem: Option<String>,
    pub conversation: String,
    pub ledger: String,
    pub model: String,
    pub usage: Value,
    pub denied: Vec<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    /// The model finished its answer. That says nothing about whether the task
    /// succeeded.
    Completed,
    /// It stopped before that: at the limit of what it may write, or because
    /// the provider cut it off.
    Incomplete,
    /// The provider answered with an error.
    Failed,
    /// There was no answer to the model call, or not in time.
    Unanswered,
    /// A part of Lattice that a turn cannot do without is gone.
    Broken,
    LedgerFailed,
    /// By this signal.
    Stopped(i32),
}

impl Outcome {
    fn name(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Incomplete => "incomplete",
            Self::Failed => "failed",
            Self::Unanswered => "unanswered",
            Self::Broken => "broken",
            Self::LedgerFailed => "ledger_failed",
            Self::Stopped(_) => "stopped",
        }
    }

    pub fn exit_code(self) -> i32 {
        match self {
            Self::Completed => 0,
            Self::Stopped(signal) => 128 + signal,
            _ => 1,
        }
    }
}

pub(super) struct Output {
    format: Format,
    to: Pipe,
}

impl Output {
    pub fn new(format: Format, to: Pipe) -> Self {
        Self { format, to }
    }

    /// Nobody can read the result any more.
    pub fn gone(&self) -> bool {
        self.to.gone()
    }

    pub fn event(&self, event: &EventEnvelope) {
        if self.format == Format::Events {
            self.line(&json!({"type": "event", "event": event}));
        }
    }

    /// A piece of what the model is writing.
    pub fn delta(&self, text: &str) {
        if self.format == Format::Events && !text.is_empty() {
            self.line(&json!({"type": "delta", "text": text}));
        }
    }

    /// Write the result, and tell whether everything was read.
    pub fn finish(self, report: &Report) -> bool {
        let mut result = json!({
            "v": 1,
            "outcome": report.outcome.name(),
            "text": report.text,
            "error": report.problem,
            "conversation": report.conversation,
            "ledger": report.ledger,
            "model": report.model,
            "usage": report.usage,
            "denied": report.denied,
        });
        match self.format {
            // An unfinished text could be taken for the answer
            Format::Text if report.outcome != Outcome::Completed => {}
            Format::Text => {
                let text = report.text.as_deref().unwrap_or_default();
                self.to.say(format!("{}\n", text.trim_end_matches('\n')));
            }
            Format::Json => self.line(&result),
            Format::Events => {
                result["type"] = json!("result");
                self.line(&result);
            }
        }
        self.to.close()
    }

    fn line(&self, value: &Value) {
        self.to.say(format!("{value}\n"));
    }
}
