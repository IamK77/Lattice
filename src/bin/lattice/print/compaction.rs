//! A conversation whose compaction failed. The context gate does not try again
//! by itself, also not after a restart, until somebody asks for it. In the
//! terminal a person does; here, going on with the conversation counts as that.

use lattice::components::context_gate::{CompactionObserver, COMPACT_CHANNEL, DECISION, SUMMARY};
use lattice::{core_events as ce, view, EventDraft, EventEnvelope, LogReader};
use serde_json::json;

use super::{since_opened, watch};

/// Whether this conversation stands still until it is compacted: the gate
/// turned its last turn away, and does not try by itself. Why it did says less:
/// somebody may have stopped a turn that waited for another attempt.
///
/// Not without the gate: nobody would answer the request, and the run would
/// wait for good.
pub(super) fn blocks(reader: &LogReader) -> std::io::Result<bool> {
    let last = reader.scan_back_types(&[ce::TURN_COMPLETED], |turn, _| Ok(Some(turn.clone())))?;
    for cause in last.iter().flat_map(|turn| &turn.causes) {
        if reader.get(cause)?.is_some_and(|cause| by_gate(&cause)) {
            let gone = since_opened(reader)?.iter().any(gate_is_gone);
            return Ok(!gone && failure(reader)?.is_some());
        }
    }
    Ok(false)
}

/// Nobody answers a request for a compaction then. A task still gets an ending.
fn gate_is_gone(event: &EventEnvelope) -> bool {
    let component = match event.event_type.as_str() {
        ce::COMPONENT_CRASHED => &event.payload["component"],
        ce::ERROR => &event.payload["detail"]["component"],
        _ => return false,
    };
    component == "ctx"
}

/// One attempt, as `/compact` asks for it.
pub(super) fn request() -> EventDraft {
    EventDraft::new(ce::EXTERNAL_INPUT, &[], json!({"channel": COMPACT_CHANNEL}))
}

/// The one that was asked for.
#[derive(Default)]
pub(super) struct Attempt {
    /// The event it is recorded as
    request: Option<String>,
    /// Why it came to nothing without failing: it ran out of time, say. The
    /// failure on record is an older one then.
    pub lapsed: Option<String>,
}

impl Attempt {
    /// Whether the attempt is over with this event, however it went.
    pub fn is_over(&mut self, reader: &LogReader, event: &EventEnvelope) -> std::io::Result<bool> {
        let Some(request) = &self.request else {
            let is_it = event.event_type == ce::EXTERNAL_INPUT
                && event.source == "ui"
                && event.payload["channel"] == COMPACT_CHANNEL;
            self.request = is_it.then(|| event.id.clone());
            return Ok(gate_is_gone(event));
        };
        let lapsed = match event.event_type.as_str() {
            ce::ERROR | ce::COMPONENT_CRASHED if gate_is_gone(event) => return Ok(true),
            // Of another component. If it was at work on this, the interruption
            // of its call comes next.
            ce::COMPONENT_CRASHED => return Ok(false),
            ce::ERROR if event.payload["code"] == "core.component_failed" => return Ok(false),
            // Something was refused, and nothing else may come of the attempt.
            // If it does, the gate keeps the task until then.
            ce::ERROR => return Ok(true),
            SUMMARY => false,
            DECISION if event.payload["action"] == "condense" => return Ok(false),
            DECISION => event.payload["action"] != "suspend",
            ce::INTERRUPTED => true,
            _ => return Ok(false),
        };
        let over = watch::follows(reader, event, request)?;
        if over && lapsed {
            let why = event.reason.clone();
            self.lapsed = Some(why.unwrap_or_else(|| "it was interrupted".into()));
        }
        Ok(over)
    }
}

fn by_gate(event: &EventEnvelope) -> bool {
    event.event_type == ce::INTERRUPTED && event.payload["by"] == "context"
}

/// Why the gate turned a request away, if that is what this event says.
fn turned_away(event: &EventEnvelope) -> Option<&str> {
    by_gate(event).then(|| event.payload["cause"].as_str())?
}

/// What to say of a turn that ended with this event. What the gate itself says
/// is for the terminal: there is no `/compact` here. And another model helps
/// here only as long as nobody has chosen one in the terminal, because the gate
/// goes by the window of that one.
pub(super) fn problem(
    reader: &LogReader,
    event: &EventEnvelope,
    lapsed: Option<&str>,
) -> Option<String> {
    const ELSE: &str = "open it in the terminal to choose a model with a larger context window, \
                        or start a new conversation";
    Some(match turned_away(event)? {
        "failed" => {
            let recorded = || failure(reader).ok().flatten();
            let why = lapsed.map(str::to_string).or_else(recorded);
            let why = why.unwrap_or_else(|| "no reason was recorded".into());
            format!(
                "the conversation is almost too long for the model, and compacting it failed. \
                 Continue it with --resume to try that once more, {ELSE}. The reason: {why}"
            )
        }
        "too_few" => format!(
            "the conversation is almost too long for the model, and has too few older messages \
             to compact. To go on, {ELSE}"
        ),
        _ => format!(
            "the conversation is almost too long for the model, and compacting it did not come \
             to an end. Continue it with --resume to try again, {ELSE}"
        ),
    })
}

fn failure(reader: &LogReader) -> std::io::Result<Option<String>> {
    let status = CompactionObserver::default().status_at(reader, reader.snapshot_end())?;
    let failure = status.and_then(|status| status.failure);
    Ok(failure.map(|failure| view::error_text(&failure.message)))
}
