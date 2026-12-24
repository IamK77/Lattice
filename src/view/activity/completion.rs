//! Correlate display completion with the current conversational model call.
//! The shared contract still decides call settlement.
use crate::{core_events as ce, EventEnvelope};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    #[default]
    Done,
    Interrupted,
    TimedOut,
    /// The context could not be compacted, so the model was not asked
    Stopped,
    /// The model call came back with an error
    Failed,
}

impl Outcome {
    pub fn label(self) -> &'static str {
        match self {
            Self::Done => "Done",
            Self::Interrupted => "Interrupted",
            Self::TimedOut => "Timed out",
            Self::Stopped => "Stopped",
            Self::Failed => "Failed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Completion {
    calls: ce::PendingCalls,
    active: Option<String>,
    identified: bool,
    pending: Option<Ending>,
    finished_turn: Option<usize>,
    /// Who was told to stop working on the active call, for want of time
    overdue: Vec<String>,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ending {
    id: String,
    outcome: Outcome,
    turn: usize,
}

impl Default for Completion {
    fn default() -> Self {
        Self {
            calls: ce::PendingCalls::new(ce::MODEL_CALL_STARTED),
            active: None,
            identified: false,
            pending: None,
            finished_turn: None,
            overdue: Vec::new(),
            outcome: Outcome::Done,
        }
    }
}

impl Completion {
    pub fn observe(&mut self, event: &EventEnvelope, turn: usize) {
        if event.event_type == ce::MODEL_CALL_STARTED {
            if event.payload.get("purpose").is_some() {
                return;
            }
            self.finished_turn = None;
            self.identified = true;
            self.active = Some(event.id.clone());
            self.pending = None;
            self.overdue.clear();
            self.outcome = Outcome::Done;
        } else if event.event_type == ce::DEADLINE_EXCEEDED {
            let active = self.active.as_ref();
            if active.is_some_and(|id| event.causes.contains(id)) {
                let component = event.payload["component"].as_str();
                self.overdue.extend(component.map(str::to_string));
            }
            return;
        } else if !matches!(
            event.event_type.as_str(),
            ce::MODEL_CALL_COMPLETED | ce::INTERRUPTED
        ) {
            return;
        }
        self.calls.observe(ce::EventRelations {
            id: &event.id,
            event_type: &event.event_type,
            causes: &event.causes,
        });
        if self
            .active
            .as_ref()
            .is_some_and(|id| !self.calls.requests().contains(id))
        {
            let outcome = if event.event_type == ce::INTERRUPTED {
                if event.payload["by"] == "deadline" {
                    Outcome::TimedOut
                } else if event.payload["by"] == "context" && event.payload["cause"].is_string() {
                    Outcome::Stopped
                } else {
                    Outcome::Interrupted
                }
            } else if event.payload["status"] == "cancelled" {
                if self.overdue.contains(&event.source) {
                    Outcome::TimedOut
                } else {
                    Outcome::Interrupted
                }
            } else if event.payload["status"] == "error" {
                Outcome::Failed
            } else {
                Outcome::Done
            };
            self.active = None;
            self.pending = Some(Ending {
                id: event.id.clone(),
                outcome,
                // Mid-call input belongs to this round. Only input arriving
                // after its outcome must outlive the old turn boundary.
                turn,
            });
        }
    }

    pub fn lands_live_text(&self, event: &EventEnvelope) -> bool {
        if !matches!(
            event.event_type.as_str(),
            ce::MODEL_CALL_COMPLETED | ce::OUTPUT_REPLY
        ) {
            return false;
        }
        !self.identified
            || self
                .pending
                .as_ref()
                .is_some_and(|end| event.id == end.id || event.causes.contains(&end.id))
    }

    /// Whether this is the end of the current call, with an error.
    pub fn fails(&self, event: &EventEnvelope) -> bool {
        let end = self.pending.as_ref();
        end.is_some_and(|end| end.id == event.id && end.outcome == Outcome::Failed)
    }

    pub fn ends_activity(&self, turn: usize) -> bool {
        self.finished_turn.is_none_or(|finished| finished == turn)
    }

    pub fn finish(&mut self, event: &EventEnvelope) -> bool {
        if let Some(end) = &self.pending {
            if event.causes.contains(&end.id) {
                self.outcome = end.outcome;
                self.finished_turn = Some(end.turn);
                self.pending = None;
                return true;
            }
        }
        // Legacy uncorrelated boundaries remain readable. They cannot close
        // an identified active call or replace its already known outcome.
        event.causes.is_empty() && self.active.is_none() && self.pending.is_none()
    }
}
