//! One expert at work, as its own thread, the stream that sent it and a
//! cancellation see it.
//!
//! Three threads meet here: the expert's, the one that records its stream (the
//! same one), and the one that records the parent's. What must happen once, the
//! report above all, is therefore decided under the lock of [`JobState`], and
//! everything said to either stream goes through its inbox.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use serde_json::{json, Value};

use crate::components::interface_permissions::retired;
use crate::components::subagent::{PERMISSION_PORT, PERMISSION_REQUESTED, PERMISSION_WITHDRAWN};
use crate::components::{interruption, operation_policy};
use crate::contracts::core_events as ce;
use crate::contracts::event::{EventDraft, EventEnvelope};
use crate::kernel::host::{Injector, StopHandle};
use crate::{LogReader, StreamRef};

#[derive(Default)]
pub(super) struct JobState {
    /// The expert has had its last word; what is left is to close its stream.
    finished: bool,
    /// The parent has been told how it ended.
    reported: bool,
    cancellation: Option<String>,
    /// Questions in the expert's stream that the parent has yet to decide.
    questions: HashSet<String>,
}

fn lock(state: &Mutex<JobState>) -> MutexGuard<'_, JobState> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn cancellation(state: &Mutex<JobState>) -> Option<String> {
    lock(state).cancellation.clone()
}

pub(super) struct Job {
    pub work: Work,
    /// Speaks in the parent's stream, as the component that sent the expert.
    back: Injector,
    /// Speaks in the expert's stream, as the one who gave it the work.
    pub entry: Injector,
    ledger: Option<String>,
    stop: StopHandle,
    pub state: Mutex<JobState>,
}

impl Job {
    pub fn new(
        work: Work,
        back: Injector,
        entry: Injector,
        ledger: Option<String>,
        stop: StopHandle,
    ) -> Self {
        Self {
            work,
            back,
            entry,
            ledger,
            stop,
            state: Mutex::default(),
        }
    }

    /// Ask the expert to stop. Its report follows when it has.
    pub fn cancel(&self, reason: &str, origin: Option<StreamRef>) -> Option<&'static str> {
        let mut state = lock(&self.state);
        if state.finished {
            return None;
        }
        if state.cancellation.is_some() {
            return Some("already_requested");
        }
        if !self.stop.request(reason.to_string(), origin) {
            return None;
        }
        state.cancellation = Some(reason.to_string());
        self.withdraw(&mut state);
        Some("requested")
    }

    /// The person interrupted the call that waits for this expert. It ends
    /// here and now, whatever the expert still does; its report comes too late.
    fn interrupt(&self, stop: &EventEnvelope) {
        let reason = "the user interrupted";
        let mut state = lock(&self.state);
        if state.reported {
            return;
        }
        state.reported = true;
        if !state.finished && state.cancellation.is_none() {
            state.cancellation = Some(reason.to_string());
            let origin = StreamRef {
                stream: stop.stream.clone(),
                event: stop.id.clone(),
            };
            self.stop.request(reason.to_string(), Some(origin));
        }
        let mut report = ExpertReport::cancelled(reason);
        if let ExpertOutcome::Cancelled { stopped, .. } = &mut report.outcome {
            *stopped = false; // it has been told to, and no more is known yet
        }
        self.work.report(&self.back, self.ledger.clone(), report);
    }

    /// The expert's last word is in, or it never came. Why it was cancelled, if
    /// it was; from now on it cannot be.
    pub fn finish(&self) -> Option<String> {
        let mut state = lock(&self.state);
        state.finished = true;
        state.cancellation.clone()
    }

    /// Tell the parent how it ended, once.
    pub fn report(&self, report: ExpertReport) {
        let mut state = lock(&self.state);
        self.withdraw(&mut state);
        if !std::mem::replace(&mut state.reported, true) {
            self.work.report(&self.back, self.ledger.clone(), report);
        }
    }

    /// See to what the expert's gate asks. `reader` reads the expert's ledger;
    /// `can_ask` tells whether the parent has a gate to ask.
    pub fn observe_expert(
        &self,
        event: &EventEnvelope,
        reader: &LogReader,
        can_ask: impl Fn() -> bool,
    ) {
        if event.event_type != operation_policy::AUTH_REQUESTED {
            return;
        }
        let refuse = |why: &str| self.answer(&event.id, false, why, None);
        if !can_ask() {
            return refuse(operation_policy::NOBODY_TO_ASK);
        }
        // Read from the call itself: what is judged has to be what would run.
        let held = event.payload["held"].as_str().unwrap_or_default();
        let call = match reader.get(held) {
            Ok(Some(call)) => call,
            Ok(None) => return refuse("The command could not be found, so nobody was asked."),
            Err(error) => return refuse(&format!("The command could not be read: {error}")),
        };
        let mut state = lock(&self.state);
        if state.finished || state.cancellation.is_some() {
            return; // it is being stopped, and the command with it
        }
        state.questions.insert(event.id.clone());
        let mut draft = EventDraft::new(
            PERMISSION_REQUESTED,
            &[&self.work.started],
            json!({
                "job": self.work.job,
                "expert": self.work.expert,
                "background": self.work.background,
                "call": self.work.call,
                "tool": call.payload["tool"],
                "arguments": call.payload["arguments"],
            }),
        );
        draft = draft.with_origin(&self.work.child, &event.id);
        self.back.emit(PERMISSION_PORT, draft);
    }

    /// What became of a question of this expert, in the stream that sent it.
    fn decided(&self, question: &str, granted: bool, why: &str, by: Option<&EventEnvelope>) {
        if lock(&self.state).questions.remove(question) {
            self.answer(question, granted, why, by);
        }
    }

    /// This once, and with the reason: the expert's gate keeps no permission.
    fn answer(&self, question: &str, approve: bool, why: &str, from: Option<&EventEnvelope>) {
        let mut draft = EventDraft::new(
            ce::EXTERNAL_INPUT,
            &[],
            json!({
                "channel": operation_policy::ANSWER_CHANNEL,
                "request": question,
                "approve": approve,
                "scope": "once",
                "reason": why,
            }),
        );
        if let Some(from) = from {
            draft = draft.with_origin(&from.stream, &from.id);
        }
        self.entry.emit("answer", draft);
    }

    fn withdraw(&self, state: &mut JobState) {
        if state.questions.is_empty() {
            return;
        }
        state.questions.clear();
        self.back.emit(
            PERMISSION_PORT,
            EventDraft::new(
                PERMISSION_WITHDRAWN,
                &[&self.work.started],
                json!({"job": self.work.job}),
            ),
        );
    }
}

/// The experts at work for one stream, and the gate they can ask.
#[derive(Clone)]
pub(super) struct Jobs(Arc<Mutex<Known>>);

struct Known {
    gate: Option<String>,
    // Weak: a job that is over is dropped, and with it its way into a stream
    // that is closed.
    at_work: HashMap<u64, Weak<Job>>,
}

impl Jobs {
    pub fn new(gate: Option<String>) -> Self {
        let at_work = HashMap::new();
        Self(Arc::new(Mutex::new(Known { gate, at_work })))
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn have_a_gate(&self) -> bool {
        self.known().gate.is_some()
    }

    pub fn add(&self, job: &Arc<Job>) {
        let at_work = &mut self.known().at_work;
        at_work.retain(|_, job| job.strong_count() > 0);
        at_work.insert(job.work.job, Arc::downgrade(job));
    }

    pub fn follower(&self, sender: &str) -> Follower {
        Follower {
            jobs: self.clone(),
            sender: sender.to_string(),
            asked: HashMap::new(),
        }
    }
}

/// Follows the ledger of the stream that sent the experts, on the thread that
/// records it.
pub(super) struct Follower {
    jobs: Jobs,
    /// The component that sends experts there
    sender: String,
    /// Questions as they are recorded there: whose they are, and which one of
    /// the expert's
    asked: HashMap<String, (Weak<Job>, String)>,
}

impl Follower {
    /// One event of that stream, as it is recorded.
    pub fn observe(&mut self, event: &EventEnvelope) {
        let gate = self.jobs.known().gate.clone();
        match event.event_type.as_str() {
            PERMISSION_REQUESTED if event.source == self.sender => {
                let job = event.payload["job"].as_u64();
                let job = job.and_then(|job| self.jobs.known().at_work.get(&job).cloned());
                let (Some(job), Some(origin)) = (job, &event.origin) else {
                    return;
                };
                self.asked
                    .insert(event.id.clone(), (job, origin.event.clone()));
                if gate.is_none() {
                    self.refuse_all(); // it was lost while this was on its way
                }
            }
            operation_policy::DECISION if gate.as_deref() == Some(&event.source) => {
                let held = event.payload["held"].as_str().unwrap_or_default();
                if let Some((job, question)) = self.asked.remove(held) {
                    if let Some(job) = job.upgrade() {
                        let granted = event.payload["verdict"] == "granted";
                        let why = event.reason.as_deref().unwrap_or_default();
                        job.decided(&question, granted, why, Some(event));
                    }
                }
            }
            ce::INTERRUPTED if interruption::is_stop(event) => {
                let jobs: Vec<_> = {
                    let known = self.jobs.known();
                    known.at_work.values().filter_map(Weak::upgrade).collect()
                };
                for job in jobs.iter().filter(|job| !job.work.background) {
                    job.interrupt(event);
                }
            }
            // The kernel ends the calls that a lost component held. A question
            // of an expert is no call, so that is for this side to do.
            _ if gate.is_some_and(|gate| retired(event, &gate)) => {
                self.jobs.known().gate = None;
                self.refuse_all();
            }
            _ => {}
        }
    }

    fn refuse_all(&mut self) {
        for (_, (job, question)) in self.asked.drain() {
            if let Some(job) = job.upgrade() {
                job.decided(&question, false, operation_policy::NOBODY_TO_ASK, None);
            }
        }
    }
}

/// One errand, as the thread doing it needs to know it.
pub(super) struct Work {
    pub job: u64,
    pub expert: String,
    pub background: bool,
    /// The call id the model gave. An outcome without it cannot be matched to
    /// the call it answers.
    pub call: Value,
    /// The call in the parent that sent it — the cause of whatever comes back.
    pub started: String,
    pub parent: String,
    pub child: String,
}

/// Keep the child's disposition separate from the presence of reply text.
/// These are local host states, not new event types or an error taxonomy.
#[derive(Debug)]
pub(super) enum ExpertOutcome {
    Success(Value),
    Failure(Value),
    Cancelled {
        reason: String,
        /// Whether it had stopped by the time of this report
        stopped: bool,
    },
}

#[derive(Debug)]
pub(super) struct ExpertReport {
    pub origin: Option<String>,
    pub outcome: ExpertOutcome,
}

impl ExpertReport {
    pub fn from_reply(event: &EventEnvelope) -> Self {
        let payload = &event.payload;
        let outcome = if payload["cancelled"] == true {
            ExpertOutcome::Cancelled {
                reason: "expert reported cancellation".into(),
                stopped: true,
            }
        } else if let Some(error) = payload.get("error").filter(|error| !error.is_null()) {
            // Preserve the original judgment fields, including optional hints.
            ExpertOutcome::Failure(error.clone())
        } else {
            ExpertOutcome::Success(payload["text"].clone())
        };
        Self {
            origin: Some(event.id.clone()),
            outcome,
        }
    }

    pub fn cancelled(reason: &str) -> Self {
        Self {
            origin: None,
            outcome: ExpertOutcome::Cancelled {
                reason: reason.to_string(),
                stopped: true,
            },
        }
    }

    pub fn failure(code: &str, message: &str) -> Self {
        Self {
            origin: None,
            outcome: ExpertOutcome::Failure(json!({
                "code": code, "message": message, "blame": "environment",
                "retryable": false, "transient": false,
            })),
        }
    }
}

/// Put one answer on the parent's ledger — as the call's outcome if the call is
/// still open, as a wake if it was answered with a job number long ago.
impl Work {
    pub fn report(&self, back: &Injector, ledger: Option<String>, report: ExpertReport) {
        let work = self;
        let job = work.job;
        let ExpertReport {
            origin: from,
            outcome,
        } = report;
        let (text, error, cancellation) = match outcome {
            ExpertOutcome::Success(text) => (text, None, None),
            ExpertOutcome::Failure(error) => (Value::Null, Some(error), None),
            ExpertOutcome::Cancelled { reason, stopped } => {
                (Value::Null, None, Some((reason, stopped)))
            }
        };
        let failed = error.as_ref().and_then(|e| e["message"].as_str());
        // Keep the historical fields and add the full error. Foreground errors
        // carry this context in details; adapters must still render the error.
        let body = json!({
            "job": job,
            "stream": work.child,
            "ledger": ledger,
            "text": text,
            "failed": failed,
            "error": error,
            "cancellation": cancellation.as_ref().map(|(reason, stopped)| json!({
                "reason": reason,
                "dispatchStopped": stopped,
                "outcome": "unknown for in-flight side effects; uncooperative in-process work may still be running"
            })),
            "interrupted": cancellation.as_ref().map(|_| "cancelled"),
        });
        // Across streams the tie is `origin` and only `origin` — `causes` is
        // checked against what the emitting stream witnessed, and an event in
        // another stream was witnessed by nobody there.
        let stamp = |draft: EventDraft| match &from {
            Some(event) => draft.with_origin(&work.child, event),
            None => draft,
        };
        if work.background {
            let summary = match failed {
                Some(problem) if error.as_ref().is_some_and(|e| e["code"] == "ask.no_stream") => {
                    format!("job {job} could not start: {problem}")
                }
                Some(problem) => format!("job {job} failed: {problem}"),
                None if cancellation.is_some() => {
                    format!("job {job} cancelled; in-flight effects may be unknown")
                }
                None => format!("job {job} finished"),
            };
            back.emit(
                "wake",
                stamp(EventDraft::new(
                    ce::WAKE,
                    &[&work.started],
                    json!({
                        "source": format!("expert:{job}"),
                        "summary": summary,
                        "body": body,
                    }),
                )),
            );
            return;
        }
        let payload = match error {
            Some(mut error) => {
                // Existing adapters render only error.message. Include the
                // judgment fields and audit pointer there without changing the
                // shared formatter; details.error retains the original object.
                error["message"] = json!(format!("Expert call failed: {body}"));
                json!({
                    "call": work.call,
                    "status": "error",
                    "error": error,
                    "details": body,
                })
            }
            None => json!({
                "call": work.call,
                "status": if body["interrupted"].as_str().is_some() { "cancelled" } else { "ok" },
                "result": body,
            }),
        };
        back.emit(
            "outcome",
            stamp(EventDraft::new(
                ce::TOOL_EXEC_COMPLETED,
                &[&work.started],
                payload,
            )),
        );
    }
}
