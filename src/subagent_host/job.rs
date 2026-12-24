//! One expert at work, as its own thread, the stream that sent it and a
//! cancellation see it.
//!
//! Three threads meet here: the expert's, which also records its stream, the one
//! that records the parent's, and the one that watches the time. What must happen once, the
//! report above all, is therefore decided under the lock of [`JobState`], and
//! everything said to either stream goes through its inbox.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::Instant;

use serde_json::{json, Value};

use super::limits::{last_call, Limits, Reached, Spent};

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
    spent: Spent,
    /// It was ended because it did not answer after its limit.
    pub ended_at_limit: bool,
}

fn lock(state: &Mutex<JobState>) -> MutexGuard<'_, JobState> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn cancellation(state: &Mutex<JobState>) -> Option<String> {
    lock(state).cancellation.clone()
}

/// Whether the expert has been told to answer because of a limit.
pub(super) fn told(state: &Mutex<JobState>) -> bool {
    lock(state).spent.told.is_some()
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
    limits: Limits,
    /// Something happened that the clock has to know about.
    changed: Condvar,
}

impl Job {
    pub fn new(
        work: Work,
        back: Injector,
        entry: Injector,
        ledger: Option<String>,
        stop: StopHandle,
        limits: Limits,
    ) -> Self {
        Self {
            work,
            back,
            entry,
            ledger,
            stop,
            state: Mutex::default(),
            limits,
            changed: Condvar::new(),
        }
    }

    /// Whether it still takes one of the places for experts at work.
    pub fn at_work(&self) -> bool {
        let state = lock(&self.state);
        !state.finished && !state.reported
    }

    /// Watches the time, on a thread of its own, until the expert is done.
    pub fn watch(&self) {
        let mut state = lock(&self.state);
        while !state.finished && state.cancellation.is_none() {
            let wait = if let Some((_, since)) = state.spent.told {
                match self.limits.grace.checked_sub(since.elapsed()) {
                    Some(left) if !left.is_zero() => Some(left),
                    _ => return self.end_at_limit(&mut state),
                }
            } else if !state.questions.is_empty() {
                None // the person has all the time in the world
            } else {
                match self.limits.time.checked_sub(state.spent.time()) {
                    Some(left) if !left.is_zero() => Some(left),
                    _ => {
                        self.call_in(&mut state, Reached::Time);
                        continue;
                    }
                }
            };
            state = match wait {
                None => self.changed.wait(state).unwrap_or_else(|e| e.into_inner()),
                Some(left) => {
                    let woken = self.changed.wait_timeout(state, left);
                    woken.unwrap_or_else(|e| e.into_inner()).0
                }
            };
        }
    }

    /// Have it answer now with what it has. The message comes first: a tool
    /// that runs is stopped and the model reads it next, in the same turn; a
    /// model call that runs is stopped with its turn, and the message, which
    /// is waiting by then, begins another one.
    fn call_in(&self, state: &mut JobState, reached: Reached) {
        state.spent.told = Some((reached, Instant::now()));
        self.changed.notify_all();
        self.say_last_call(reached);
        self.stop_what_runs();
        // What it was going to do now is not done, so nobody has to allow it.
        self.withdraw(state);
    }

    fn say_last_call(&self, reached: Reached) {
        let text = json!({"text": last_call(reached)});
        self.entry
            .emit("user", EventDraft::new(ce::USER_MESSAGE, &[], text));
    }

    /// How the expert's turn ended, once its stream is quiet: `None` if a limit
    /// cut it off, and the answer is still to come.
    ///
    /// The message can go down with the turn, as when it was read in a
    /// compaction that was stopped. Then nothing else would bring an answer, so
    /// it is said again. Once: what fails a second time, such as a compaction
    /// that cannot be done, fails at once and every time.
    pub fn answer(&self, reader: &LogReader) -> std::io::Result<Option<ExpertReport>> {
        let told = lock(&self.state).spent.told;
        let mut cut_off = false;
        let reply = reader.scan_back_types(&[ce::OUTPUT_REPLY], |event, _| {
            if told.is_some() && event.payload["cancelled"] == true {
                cut_off = true;
                return Ok(None);
            }
            Ok(Some(ExpertReport::from_reply(event)))
        })?;
        if let (None, Some((reached, _)), true) = (&reply, told, cut_off) {
            let mut state = lock(&self.state);
            if std::mem::replace(&mut state.spent.reminded, true) {
                state.ended_at_limit = true;
                return Ok(Some(ExpertReport::last_words(reader)));
            }
            self.say_last_call(reached);
            return Ok(None);
        }
        let none =
            || ExpertReport::failure("ask.no_reply", "expert turn completed without a reply");
        Ok(Some(reply.unwrap_or_else(none)))
    }

    fn stop_what_runs(&self) {
        let stop = json!({"by": "user"});
        self.entry
            .emit("interrupt", EventDraft::new(ce::INTERRUPTED, &[], stop));
    }

    fn end_at_limit(&self, state: &mut JobState) {
        let reason = "no answer in the time it had after its limit".to_string();
        self.stop.request(reason.clone(), None);
        state.cancellation = Some(reason);
        state.ended_at_limit = true;
    }

    /// Count the rounds, and stop the tools that are called after a limit.
    fn observe_limits(&self, event: &EventEnvelope, reader: &LogReader) {
        let calls = event.payload["toolCalls"].as_array();
        match event.event_type.as_str() {
            ce::MODEL_CALL_COMPLETED if calls.is_some_and(|calls| !calls.is_empty()) => {
                let mut state = lock(&self.state);
                state.spent.rounds += 1;
                if state.spent.rounds > self.limits.rounds && state.spent.told.is_none() {
                    self.call_in(&mut state, Reached::Rounds);
                }
            }
            ce::TOOL_EXEC_STARTED if told(&self.state) => {
                // Each call once, not the copies that gates pass on: an
                // interruption reaches what comes from an earlier call.
                let cause = event.causes.first().map(|id| reader.get(id));
                let copy = matches!(cause, Some(Ok(Some(cause)))
                    if cause.event_type == ce::TOOL_EXEC_STARTED);
                if !copy {
                    self.stop_what_runs();
                }
            }
            _ => {}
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
        self.changed.notify_all();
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
            self.changed.notify_all();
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
        self.changed.notify_all();
        state.cancellation.clone()
    }

    pub fn ended_at_limit(&self) -> bool {
        lock(&self.state).ended_at_limit
    }

    /// Tell the parent how it ended, once.
    pub fn report(&self, mut report: ExpertReport) {
        let mut state = lock(&self.state);
        self.withdraw(&mut state);
        // One that was cancelled did not end because of a limit.
        if !matches!(report.outcome, ExpertOutcome::Cancelled { .. }) {
            let success = matches!(report.outcome, ExpertOutcome::Success(_));
            let answered = success && !state.ended_at_limit;
            report.limit = state.spent.limit(&self.limits, answered);
        }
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
            return self.observe_limits(event, reader);
        }
        let refuse = |why: &str| self.tell_gate(&event.id, false, why, None);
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
        state.spent.waits(true);
        self.changed.notify_all();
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
        let mut state = lock(&self.state);
        if !state.questions.remove(question) {
            return;
        }
        if state.questions.is_empty() {
            state.spent.waits(false);
            self.changed.notify_all();
        }
        self.tell_gate(question, granted, why, by);
    }

    /// This once, and with the reason: the expert's gate keeps no permission.
    fn tell_gate(&self, question: &str, approve: bool, why: &str, from: Option<&EventEnvelope>) {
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
    /// The number of the last event with which the person stopped everything
    stopped: u64,
    // Weak: a job that is over is dropped, and with it its way into a stream
    // that is closed.
    at_work: HashMap<u64, Weak<Job>>,
}

impl Jobs {
    pub fn new(gate: Option<String>) -> Self {
        let at_work = HashMap::new();
        Self(Arc::new(Mutex::new(Known {
            gate,
            stopped: 0,
            at_work,
        })))
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether the person stopped everything after this event.
    pub fn stopped_since(&self, seq: u64) -> bool {
        self.known().stopped > seq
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
                    let mut known = self.jobs.known();
                    known.stopped = event.seq;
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
        /// Whether it had begun at all
        began: bool,
    },
}

#[derive(Debug)]
pub(super) struct ExpertReport {
    pub origin: Option<String>,
    pub outcome: ExpertOutcome,
    /// Which limit made it answer, if one did
    pub limit: Option<Value>,
}

impl ExpertReport {
    pub fn from_reply(event: &EventEnvelope) -> Self {
        let payload = &event.payload;
        let outcome = if payload["cancelled"] == true {
            ExpertOutcome::Cancelled {
                reason: "expert reported cancellation".into(),
                stopped: true,
                began: true,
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
            limit: None,
        }
    }

    pub fn cancelled(reason: &str) -> Self {
        Self {
            origin: None,
            outcome: ExpertOutcome::Cancelled {
                reason: reason.to_string(),
                stopped: true,
                began: true,
            },
            limit: None,
        }
    }

    /// Of an expert that was never started.
    pub fn not_begun(reason: &str) -> Self {
        let mut report = Self::cancelled(reason);
        if let ExpertOutcome::Cancelled { began, .. } = &mut report.outcome {
            *began = false;
        }
        report
    }

    /// Of an expert that never answered after its limit: what it said last.
    pub fn last_words(reader: &LogReader) -> Self {
        let said = reader.scan_back_types(&[ce::MODEL_CALL_COMPLETED], |event, _| {
            let text = event.payload["text"].as_str().map(str::trim);
            let said = text.is_some_and(|text| !text.is_empty());
            if !said {
                return Ok(None);
            }
            // Not a summary for a compaction, which is an answer, too.
            let asked = event.causes.first().map(|id| reader.get(id));
            let asked = asked.transpose()?.flatten();
            let own = asked.is_some_and(|asked| asked.payload.get("purpose").is_none());
            Ok(own.then(|| event.clone()))
        });
        match said {
            Ok(Some(event)) => Self {
                origin: Some(event.id.clone()),
                outcome: ExpertOutcome::Success(event.payload["text"].clone()),
                limit: None,
            },
            _ => Self::failure(
                "ask.limit",
                "the expert reached its limit and did not answer; its ledger has what it did",
            ),
        }
    }

    pub fn failure(code: &str, message: &str) -> Self {
        Self {
            origin: None,
            outcome: ExpertOutcome::Failure(json!({
                "code": code, "message": message, "blame": "environment",
                "retryable": false, "transient": false,
            })),
            limit: None,
        }
    }
}

/// Put one answer on the parent's ledger — as the call's outcome if the call is
/// still open, as a wake if it was answered with a job number long ago.
impl Work {
    /// Read out of a request; `started` is the call that made it.
    pub fn of(parent: &str, body: &Value, started: &str) -> Option<Self> {
        body["prompt"].as_str()?;
        let job = body["job"].as_u64()?;
        Some(Self {
            job,
            background: body["background"].as_bool().unwrap_or(true),
            call: body["call"].clone(),
            started: started.to_string(),
            parent: parent.to_string(),
            child: format!("{parent}-sub-{job}"),
            expert: body["expert"].as_str()?.to_string(),
        })
    }

    pub fn report(&self, back: &Injector, ledger: Option<String>, report: ExpertReport) {
        let work = self;
        let job = work.job;
        let ExpertReport {
            origin: from,
            outcome,
            limit,
        } = report;
        let (text, error, cancellation) = match outcome {
            ExpertOutcome::Success(text) => (text, None, None),
            ExpertOutcome::Failure(error) => (Value::Null, Some(error), None),
            ExpertOutcome::Cancelled {
                reason,
                stopped,
                began,
            } => (Value::Null, None, Some((reason, stopped, began))),
        };
        let failed = error.as_ref().and_then(|e| e["message"].as_str());
        // Keep the historical fields and add the full error. Foreground errors
        // carry this context in details; adapters must still render the error.
        let began = !matches!(cancellation, Some((_, _, false)));
        let mut body = json!({
            "job": job,
            "stream": began.then_some(&work.child),
            "ledger": ledger,
            "text": text,
            "failed": failed,
            "error": error,
            "cancellation": cancellation.as_ref().map(|(reason, stopped, began)| json!({
                "reason": reason,
                "dispatchStopped": stopped,
                "outcome": match began {
                    true => "unknown for in-flight side effects; uncooperative in-process work may still be running",
                    false => "it had not begun, so nothing was done",
                }
            })),
            "interrupted": cancellation.as_ref().map(|_| "cancelled"),
        });
        let answered = limit.as_ref().map(|limit| limit["answered"] == true);
        if let Some(limit) = limit {
            body["limit"] = limit;
        }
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
                None if !began => format!("job {job} cancelled before it began"),
                None if cancellation.is_some() => {
                    format!("job {job} cancelled; in-flight effects may be unknown")
                }
                None if answered == Some(true) => format!("job {job} answered at its limit"),
                None if answered == Some(false) => {
                    format!("job {job} was ended at its limit without an answer")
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
