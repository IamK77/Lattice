//! How a turn ends: the loop instance's `finish` options, and how far the
//! current turn has got. Everything here is off unless configured.
//!
//! A turn runs until this loop records `turn_completed`. Parking on waiting
//! receipts, or a restart, does not end it, so the counts carry on.

use std::collections::HashSet;
use std::io;
use std::num::NonZeroUsize;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::{contracts::core_events as ce, EventEnvelope, LogReader};

/// The payload `reason` of a reply that ended a turn without its finish tool.
const TOOL_MISSING: &str = "finish_tool_missing";

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Options {
    /// A successful result from one of these ends the turn.
    #[serde(default)]
    tools: Vec<String>,
    /// After this many rounds of tool calls, only the finish tools may be
    /// called.
    max_tool_rounds: Option<NonZeroUsize>,
    /// A plain answer does not end the turn: remind the model once.
    require: Option<Require>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Require {
    reminder: String,
}

/// The tool result that ended the turn, and the model answer that asked for
/// it: a reader that follows model calls learns the turn is over from that id.
pub(super) struct Finished {
    pub result: String,
    pub answer: String,
    pub by: Value,
}

/// What to do with a model answer that calls no tools.
pub(super) enum Answer {
    /// It ends the turn, as it always does without `require`.
    Final,
    /// Ask once more, with this text as the last message of that request.
    Remind(String),
    /// Reminded already: the turn ends, marked as not finished.
    Unfinished,
}

#[derive(Default)]
pub(super) struct Finish {
    options: Options,
    invalid: Option<String>,
    rounds: usize,
    /// The model answer whose tool calls make up the current round.
    answer: String,
    reminded: bool,
    finished: Option<Finished>,
}

impl Finish {
    pub fn from_config(config: Option<&Value>) -> Self {
        let Some(value) = config
            .and_then(|config| config.get("finish"))
            .filter(|value| !value.is_null())
        else {
            return Self::default();
        };
        // A derived struct would also accept an array of its fields in order.
        let options = if value.is_object() {
            Options::deserialize(value).map_err(|error| error.to_string())
        } else {
            Err("expected an object".into())
        };
        match options.and_then(Options::checked) {
            Ok(options) => Self {
                options,
                ..Self::default()
            },
            Err(error) => Self {
                invalid: Some(format!("invalid `finish` options: {error}")),
                ..Self::default()
            },
        }
    }

    /// Why this loop must not run, if its options could not be read.
    pub fn invalid(&self) -> Option<&str> {
        self.invalid.as_deref()
    }

    /// Recount the turn a previous process left open, from this loop's own
    /// events after its last `turn_completed`.
    pub fn restore(&mut self, reader: &LogReader, owner: &str) -> io::Result<()> {
        self.reset();
        if self.options.max_tool_rounds.is_none() && self.options.require.is_none() {
            return Ok(());
        }
        let mut answers = HashSet::new();
        let mut asks = Vec::new();
        reader.scan_back_headers(|header, _| {
            if header.source != owner || header.has_purpose {
                return Ok(None);
            }
            match header.event_type.as_str() {
                ce::TURN_COMPLETED => return Ok(Some(())),
                // Every call of one round is caused by the same model answer.
                ce::TOOL_EXEC_STARTED => answers.extend(header.causes.first().cloned()),
                ce::MODEL_CALL_STARTED => asks.push(header.id.clone()),
                _ => {}
            }
            Ok(None)
        })?;
        self.rounds = answers.len();
        if self.options.require.is_some() {
            for id in asks {
                let ask = reader.get(&id)?.ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("indexed model request {id} is missing"),
                    )
                })?;
                // The loop sends inline material for nothing but the reminder.
                if ask.payload["input"]["parts"]
                    .as_array()
                    .is_some_and(|parts| parts.iter().any(|part| part.get("inline").is_some()))
                {
                    self.reminded = true;
                    break;
                }
            }
        }
        Ok(())
    }

    /// Put the tools into the next request of this turn.
    ///
    /// With no finish tool, all of them stay after the limit, and `toolChoice`
    /// says that none may be called: a service that sees other tools than
    /// before reads nothing from its prompt cache, and Claude refuses its
    /// earlier thinking. Finish tools are offered alone, because `tool_choice`
    /// in the Messages format cannot allow some tools and rule out the others.
    pub fn offer(&self, mut tools: Vec<Value>, request: &mut Value) {
        let limit = self.options.max_tool_rounds;
        if limit.is_some_and(|limit| self.rounds >= limit.get()) {
            if self.options.tools.is_empty() {
                request["toolChoice"] = json!("none");
            } else {
                tools.retain(|tool| self.ends_turn(tool["name"].as_str()));
            }
        }
        request["tools"] = json!(tools);
    }

    pub fn round_started(&mut self, answer: &str) {
        self.rounds += 1;
        self.answer = answer.to_string();
    }

    /// Note a tool result of the current round. A failed finish tool does not
    /// end the turn: the model sees the error and can try again.
    pub fn observe_result(&mut self, reader: &LogReader, result: &EventEnvelope) -> io::Result<()> {
        if self.options.tools.is_empty()
            || self.finished.is_some()
            || result.payload["status"] != "ok"
        {
            return Ok(());
        }
        for cause in &result.causes {
            let Some(request) = reader.header(cause)? else {
                continue;
            };
            if request.event_type == ce::TOOL_EXEC_STARTED
                && self.ends_turn(request.tool.as_deref())
            {
                self.finished = Some(Finished {
                    result: result.id.clone(),
                    answer: self.answer.clone(),
                    by: json!({"call": result.payload["call"], "tool": request.tool}),
                });
                break;
            }
        }
        Ok(())
    }

    /// Asked once the whole round is in, so no result is left behind.
    pub fn take_finished(&mut self) -> Option<Finished> {
        self.finished.take()
    }

    /// Cancelled and failed calls end the turn as usual: a reminder would
    /// restart what a person just stopped.
    pub fn judge(&mut self, answer: &Value) -> Answer {
        match &self.options.require {
            Some(require) if answer["status"] == "ok" => {
                if std::mem::replace(&mut self.reminded, true) {
                    Answer::Unfinished
                } else {
                    Answer::Remind(require.reminder.clone())
                }
            }
            _ => Answer::Final,
        }
    }

    /// The turn has ended; the next one starts from zero.
    pub fn reset(&mut self) {
        self.rounds = 0;
        self.reminded = false;
        self.finished = None;
    }

    fn ends_turn(&self, tool: Option<&str>) -> bool {
        tool.is_some_and(|tool| self.options.tools.iter().any(|name| name == tool))
    }
}

impl Options {
    fn checked(self) -> Result<Self, String> {
        if self.tools.iter().any(|name| name.trim().is_empty()) {
            return Err("`tools` must not contain an empty name".into());
        }
        if let Some(require) = &self.require {
            if self.tools.is_empty() {
                return Err("`require` needs at least one tool in `tools`".into());
            }
            if require.reminder.trim().is_empty() {
                return Err("`require.reminder` must not be empty".into());
            }
        }
        Ok(self)
    }
}

/// The fields a reply adds when its turn ended without the finish tool.
pub(super) fn mark_unfinished(reply: &mut Value) {
    reply["finished"] = json!(false);
    reply["reason"] = json!(TOOL_MISSING);
}
