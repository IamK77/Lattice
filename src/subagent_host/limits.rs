//! What one expert may take, and how it is brought to an end when it has taken
//! that. The numbers are a judgement, not a measurement: enough for one errand,
//! and little enough that a command that hangs does not keep an expert forever.

use std::time::{Duration, Instant};

use serde_json::{json, Value};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Experts at work at the same time. More of them wait for their turn.
    pub at_once: usize,
    /// Rounds of tool calls
    pub rounds: usize,
    /// Time at work, without what it waits for the person
    pub time: Duration,
    /// Time to answer after a limit, before it is ended
    pub grace: Duration,
    /// How long an answer from the background waits for others that are due.
    /// Too short for a person to notice, and long enough for experts that were
    /// sent together and take about as long.
    pub together: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            at_once: 4,
            rounds: 50,
            time: Duration::from_secs(30 * 60),
            grace: Duration::from_secs(2 * 60),
            together: Duration::from_secs(5),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reached {
    Rounds,
    Time,
}

/// What an expert has taken so far.
pub(super) struct Spent {
    pub rounds: usize,
    began: Instant,
    paused: Duration,
    /// Since when it waits for the person, if it does
    waits: Option<Instant>,
    /// The limit it has reached, and when it was told
    pub told: Option<(Reached, Instant)>,
    /// It was told again, because a turn ended without an answer.
    pub reminded: bool,
}

impl Default for Spent {
    fn default() -> Self {
        Self {
            rounds: 0,
            began: Instant::now(),
            paused: Duration::ZERO,
            waits: None,
            told: None,
            reminded: false,
        }
    }
}

impl Spent {
    pub fn waits(&mut self, waits: bool) {
        match (waits, self.waits) {
            (true, None) => self.waits = Some(Instant::now()),
            (false, Some(since)) => {
                self.paused += since.elapsed();
                self.waits = None;
            }
            _ => {}
        }
    }

    pub fn time(&self) -> Duration {
        let waits = self.waits.map(|since| since.elapsed());
        let all = self.began.elapsed();
        all.saturating_sub(self.paused + waits.unwrap_or_default())
    }

    /// For the report, if a limit had a part in how it ended.
    pub fn limit(&self, limits: &Limits, answered: bool) -> Option<Value> {
        let (reached, _) = self.told?;
        let which = match reached {
            Reached::Rounds => format!("{} rounds of tool calls", limits.rounds),
            Reached::Time => format!("{} minutes", limits.time.as_secs() / 60),
        };
        let note = match answered {
            true => format!(
                "The expert had to answer at its limit of {which}, so the work may not be finished."
            ),
            false => format!(
                "The expert reached its limit of {which} and did not answer. The text is the last \
                 thing it said before, if it said anything; its ledger has what it did."
            ),
        };
        Some(json!({
            "reached": match reached { Reached::Rounds => "rounds", Reached::Time => "time" },
            "rounds": self.rounds,
            "seconds": self.time().as_secs(),
            "answered": answered,
            "note": note,
        }))
    }
}

/// Said to an expert that has reached a limit.
pub(super) fn last_call(reached: Reached) -> String {
    let what = match reached {
        Reached::Rounds => "You have used all of your rounds of tool calls.",
        Reached::Time => "Your time is up.",
    };
    format!(
        "{what} Do not call any more tools. Answer now with what you have: what you found or \
         changed, and what is not done."
    )
}
