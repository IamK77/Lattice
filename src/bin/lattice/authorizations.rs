//! Ledger questions and local answers have different lifetimes. Answering
//! hides one question immediately; only a recorded outcome settles its fact.

use lattice::{
    components::{browser_tools, operation_policy, skill_library::asking, trust_policy},
    contracts::document,
    core_events as ce,
    view::{AuthorizationChoice as Choice, AuthorizationPrompt, AuthorizationRequest},
    EventEnvelope,
};
use std::time::{Duration, Instant};

#[cfg(test)]
#[path = "authorizations/tests.rs"]
mod tests;

/// How long the keys must have rested before they are for the card that opened,
/// or for what is there again after it. One pressed sooner was on its way to
/// something else.
const SETTLED: Duration = Duration::from_secs(1);

#[derive(Default)]
pub(super) struct Authorizations {
    questions: Vec<Question>,
    reader: Option<lattice::LogReader>,
    scoped: bool,
    /// When a card last appeared or went, or a key was pressed that is not for it
    disturbed: Option<Instant>,
    /// When no key was waiting to be read. The next one was pressed after that.
    quiet: Option<Instant>,
}

struct Details {
    asks: AuthorizationRequest,
    /// False if what is asked about cannot be shown
    once: bool,
    flow: bool,
    permanent: bool,
}

impl Details {
    /// `arguments` are those of the call that is held back.
    fn from_event(event: &EventEnvelope, arguments: &serde_json::Value) -> Self {
        let is_skill = event.event_type == asking::AUTH_REQUESTED;
        Self {
            asks: lattice::view::authorization_request(&event.payload, arguments),
            once: !is_skill || event.payload["instructions"].is_string(),
            // The next skill is another one
            flow: !is_skill
                && (event.event_type != operation_policy::AUTH_REQUESTED
                    || event.payload["grants"]
                        .as_array()
                        .is_some_and(|g| !g.is_empty())),
            permanent: event.event_type == trust_policy::AUTH_REQUESTED,
        }
    }
}

struct Question {
    request: String,
    held: String,
    // Kept with its occurrence, not in a set keyed by ID: folding has never
    // deduplicated requests. Local presentation is excluded from snapshots.
    answered_locally: bool,
    selected: Choice,
    detail_line: usize,
    details: std::cell::OnceCell<Details>,
}

impl Authorizations {
    pub fn bind_reader(&mut self, reader: lattice::LogReader) {
        self.reader = Some(reader);
    }

    pub fn set_scoped(&mut self, supported: bool) {
        self.scoped = supported;
    }

    pub fn prompt(&self) -> std::io::Result<Option<AuthorizationPrompt>> {
        let Some(question) = self.questions.iter().find(|q| !q.answered_locally) else {
            return Ok(None);
        };
        if question.details.get().is_none() {
            let details = if let Some(reader) = &self.reader {
                let mut event = reader.get(&question.request)?.ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "authorization request is missing",
                    )
                })?;
                // They can be long, and are in a file beside the ledger then
                if let Some(text) = event.payload.get_mut("instructions") {
                    let shelves = reader.shelves();
                    *text = document::resolve(text, shelves.as_ref()).unwrap_or_default();
                }
                let call = reader.get(&question.held)?;
                let arguments = call.map(|call| call.payload["arguments"].clone());
                Details::from_event(&event, &arguments.unwrap_or_default())
            } else {
                // Headless state fixtures can restore IDs without a backing ledger.
                Details {
                    asks: AuthorizationRequest {
                        title: format!("Request {}", question.request),
                        ..Default::default()
                    },
                    once: true,
                    flow: false,
                    permanent: false,
                }
            };
            let _ = question.details.set(details);
        }
        let details = question.details.get().expect("resolved question");
        let mut choices = Vec::new();
        // Legacy admission answers persist trust. Never label that as once.
        if details.once && (self.scoped || !details.permanent) {
            choices.push(Choice::Once);
        }
        if self.scoped && details.flow {
            choices.push(Choice::Flow);
        }
        if details.permanent {
            choices.push(Choice::Permanent);
        }
        choices.push(Choice::Refuse);
        let selected = if choices.contains(&question.selected) {
            question.selected
        } else {
            Choice::Refuse
        };
        Ok(Some(AuthorizationPrompt {
            request: question.request.clone(),
            asks: details.asks.clone(),
            choices,
            selected,
            detail_line: question.detail_line,
        }))
    }

    pub fn select_refuse(&mut self) {
        if let Some(question) = self.questions.iter_mut().find(|q| !q.answered_locally) {
            question.selected = Choice::Refuse;
        }
    }

    pub fn move_selection(&mut self, delta: isize) -> std::io::Result<()> {
        if let Some(prompt) = self.prompt()? {
            let at = prompt
                .choices
                .iter()
                .position(|c| *c == prompt.selected)
                .unwrap_or(0);
            let next = at
                .saturating_add_signed(delta)
                .min(prompt.choices.len() - 1);
            if let Some(question) = self.questions.iter_mut().find(|q| !q.answered_locally) {
                question.selected = prompt.choices[next];
            }
        }
        Ok(())
    }

    pub fn scroll_to(&mut self, line: usize) {
        if let Some(question) = self.questions.iter_mut().find(|q| !q.answered_locally) {
            question.detail_line = line;
        }
    }

    #[cfg(test)]
    pub fn answer_selected(&mut self) -> Option<(String, bool)> {
        let prompt = self.prompt().ok()??;
        self.answer_oldest();
        Some((prompt.request, prompt.selected != Choice::Refuse))
    }

    pub fn next(&self) -> Option<&str> {
        self.questions
            .iter()
            .find(|q| !q.answered_locally)
            .map(|q| q.request.as_str())
    }
    #[cfg(test)]
    pub fn answerable_count(&self) -> usize {
        self.questions
            .iter()
            .filter(|q| !q.answered_locally)
            .count()
    }
    pub fn answer_oldest(&mut self) -> Option<String> {
        let question = self.questions.iter_mut().find(|q| !q.answered_locally)?;
        question.answered_locally = true;
        let request = question.request.clone();
        self.disturb();
        Some(request)
    }

    /// A card has just appeared or gone, or a key was pressed that is not for
    /// it. Nor were the arrows before that key.
    pub fn disturb(&mut self) {
        self.select_refuse();
        self.disturbed = Some(Instant::now());
    }

    /// No key was waiting to be read then. While the program is busy or hangs,
    /// some may be: when they are read says little about when they were pressed.
    pub fn quiet(&mut self, then: Instant) {
        self.quiet = Some(then);
    }

    /// Whether the key just read can be meant for what is on the screen.
    pub fn is_settled(&self) -> bool {
        self.disturbed.is_none_or(|at| {
            self.quiet
                .is_some_and(|quiet| quiet.duration_since(at) >= SETTLED)
        })
    }

    /// Time counts from when a card can be seen, which is later than its
    /// question when that waited in another tab or was there at the start.
    /// `shown` is the card drawn before.
    pub fn drawn(&mut self, shown: &mut Option<String>) {
        if self.next() != shown.as_deref() {
            *shown = self.next().map(str::to_owned);
            self.disturb();
        }
    }

    #[cfg(test)]
    /// This much time passes, and then nothing waits to be read.
    pub fn pass(&mut self, time: Duration) {
        self.disturbed = self.disturbed.map(|at| at.checked_sub(time).unwrap());
        self.quiet(Instant::now());
    }

    /// The person has looked at the card for a while.
    pub fn settle(&mut self) {
        self.disturbed = None;
    }
    pub fn history(&self) -> Vec<(String, String)> {
        self.questions
            .iter()
            .map(|q| (q.request.clone(), q.held.clone()))
            .collect()
    }
    /// Installing historical state resets the local answers, as replacing the
    /// old live queue did. Reopening an unresolved question is not a resend.
    pub fn restore(&mut self, questions: Vec<(String, String)>) {
        self.change(|state| {
            state.questions = questions
                .into_iter()
                .map(|(request, held)| Question {
                    request,
                    held,
                    answered_locally: false,
                    selected: Choice::Refuse,
                    detail_line: 0,
                    details: std::cell::OnceCell::new(),
                })
                .collect();
        });
    }
    pub fn observe(&mut self, event: &EventEnvelope) {
        self.change(|state| state.fold(event));
    }
    /// Another card may be the open one afterwards, or none.
    fn change(&mut self, act: impl FnOnce(&mut Self)) {
        let open = self.next().map(str::to_owned);
        act(self);
        if self.next() != open.as_deref() {
            self.disturb();
        }
    }
    fn fold(&mut self, event: &EventEnvelope) {
        if event.event_type == operation_policy::AUTH_REQUESTED
            || event.event_type == trust_policy::AUTH_REQUESTED
            || event.event_type == browser_tools::AUTH_REQUESTED
            || event.event_type == lattice::components::expert_definitions::AUTH_REQUESTED
            || event.event_type == asking::AUTH_REQUESTED
        {
            let held = event.payload["held"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| event.causes.first().cloned())
                .unwrap_or_default();
            // With a ledger at hand the prompt reads the call from it.
            let details = match &self.reader {
                Some(_) => std::cell::OnceCell::new(),
                None => Details::from_event(event, &serde_json::Value::Null).into(),
            };
            self.questions.push(Question {
                request: event.id.clone(),
                held,
                answered_locally: false,
                selected: Choice::Refuse,
                detail_line: 0,
                details,
            });
        } else if event.event_type == operation_policy::DECISION
            || event.event_type == trust_policy::DECISION
            || event.event_type == browser_tools::DECISION
            || event.event_type == lattice::components::expert_definitions::DECISION
            || event.event_type == asking::DECISION
            || ce::is_outcome(&event.event_type)
        {
            self.questions.retain(|question| {
                !event.causes.iter().any(|cause| cause == &question.held)
                    && event.payload["held"].as_str() != Some(question.held.as_str())
            });
        }
    }
}
