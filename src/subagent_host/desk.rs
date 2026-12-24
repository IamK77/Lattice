//! Where the experts of one stream are kept, from the moment one is asked for.
//!
//! Everything that the person or the model can do about an expert is seen to
//! here, on the thread that records the stream, as it is recorded: stop it,
//! move it to the background, answer its question. None of that waits for the
//! host, which only starts experts, and may be busy with that, or be gone.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::json;

use super::job::{ExpertReport, Job, Work};
use super::Running;
use crate::background_aliases::{operations, Kind};
use crate::components::interface_permissions::retired;
use crate::components::shell_tools::MOVE_CHANNEL;
use crate::components::subagent::{CANCEL_REQUESTED, PERMISSION_REQUESTED, STREAM_REQUESTED};
use crate::components::{interruption, operation_policy};
use crate::contracts::core_events as ce;
use crate::contracts::event::{EventDraft, EventEnvelope};
use crate::kernel::host::Injector;
use crate::{LogReader, StreamRef};

/// Answers from the background on their way into the parent's stream. Each of
/// them would cost a turn, in which the model reads the whole conversation.
pub(super) struct Post {
    back: Injector,
    /// Whether somebody sees to it that what is held goes out in time
    holds: bool,
    held: Mutex<Held>,
}

#[derive(Default)]
struct Held {
    wakes: Vec<EventDraft>,
    since: Option<Instant>,
    /// Experts in the background that have not reported yet
    due: usize,
    /// Nothing is held any more: the stream closes.
    closing: bool,
    /// See [`super::Limits::together`]
    together: Duration,
}

impl Post {
    fn new(back: Injector, holds: bool) -> Self {
        let held = Mutex::default();
        Self { back, holds, held }
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn hold_for(&self, together: Duration) {
        self.held().together = together;
    }

    pub fn expect(&self) {
        self.held().due += 1;
    }

    pub fn send(&self, wake: EventDraft) {
        let mut held = self.held();
        held.due = held.due.saturating_sub(1);
        held.wakes.push(wake);
        held.since.get_or_insert_with(Instant::now);
        if !self.holds || held.closing || held.due == 0 {
            self.let_go(&mut held);
        }
    }

    /// Only the last one begins a turn. The model reads the others in it.
    fn let_go(&self, held: &mut Held) {
        held.since = None;
        let last = held.wakes.len().saturating_sub(1);
        for (at, mut wake) in std::mem::take(&mut held.wakes).into_iter().enumerate() {
            if at < last {
                wake.payload["quiet"] = json!(true);
            }
            self.back.emit("wake", wake);
        }
    }

    /// Let go of what was held for long enough. How long until there is more.
    pub fn flush_due(&self) -> Option<Duration> {
        let mut held = self.held();
        let left = held.together.saturating_sub(held.since?.elapsed());
        if left.is_zero() {
            self.let_go(&mut held);
            return None;
        }
        Some(left)
    }

    pub fn let_go_now(&self) {
        self.let_go(&mut self.held());
    }

    pub fn close(&self) {
        let mut held = self.held();
        held.closing = true;
        self.let_go(&mut held);
    }
}

#[derive(Clone)]
pub(super) struct Desk(Arc<Shared>);

struct Shared {
    parent: String,
    back: Injector,
    reader: Option<LogReader>,
    post: Arc<Post>,
    /// Tells the host that there may be something to do
    bell: Option<Sender<super::Ring>>,
    state: Mutex<State>,
}

struct State {
    gate: Option<String>,
    running: Option<Running>,
    jobs: HashMap<u64, Arc<Job>>,
    waiting: VecDeque<Arc<Job>>,
    /// Why no expert can be sent any more
    closed: Option<&'static str>,
}

impl Desk {
    pub fn new(
        parent: &str,
        back: Injector,
        reader: Option<LogReader>,
        gate: Option<String>,
        bell: Option<Sender<super::Ring>>,
    ) -> Self {
        Self(Arc::new(Shared {
            parent: parent.to_string(),
            post: Arc::new(Post::new(back.clone(), bell.is_some())),
            back,
            reader,
            bell,
            state: Mutex::new(State {
                gate,
                running: None,
                jobs: HashMap::new(),
                waiting: VecDeque::new(),
                closed: None,
            }),
        }))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn ring(&self) {
        if let Some(bell) = &self.0.bell {
            let _ = bell.send(super::Ring::Look);
        }
    }

    pub fn post(&self) -> &Post {
        &self.0.post
    }

    pub fn has_a_gate(&self) -> bool {
        self.state().gate.is_some()
    }

    /// The model that the stream runs with from now on, and what its thinking
    /// was set to when it began.
    pub fn runs_with(&self, running: Option<Running>) {
        self.state().running = running;
    }

    /// The next expert to start. Forgets those that are over.
    pub fn next(&self) -> Option<Arc<Job>> {
        let mut state = self.state();
        state.jobs.retain(|_, job| !job.over());
        while let Some(job) = state.waiting.pop_front() {
            if job.waits() {
                return Some(job);
            }
        }
        None
    }

    fn all(&self) -> Vec<Arc<Job>> {
        self.state().jobs.values().cloned().collect()
    }

    /// An expert is wanted. It is known here before the event is delivered to
    /// anybody, so nothing can happen to it that is not noticed.
    fn take(&self, request: &EventEnvelope) {
        let started = request.causes.first().map_or("", String::as_str);
        let Some(work) = Work::of(&self.0.parent, &request.payload, started) else {
            return;
        };
        let running = self.state().running.clone().map(|(entry, set)| {
            let reader = self.0.reader.as_ref();
            let effort = match reader {
                Some(reader) => crate::session::present_effort(reader, set),
                None => set,
            };
            (entry, effort)
        });
        let (back, post) = (self.0.back.clone(), self.0.post.clone());
        let job = Arc::new(Job::new(work, back, post, request.clone(), running));
        let closed = {
            let mut state = self.state();
            if state.closed.is_none() {
                state.jobs.insert(job.work.job, job.clone());
                state.waiting.push_back(job.clone());
            }
            state.closed
        };
        if let Some(why) = closed {
            return job.fail(why);
        }
        // The person may have interrupted after the call was made, and before
        // it got here.
        let reader = self.0.reader.as_ref();
        let sent = reader.and_then(|reader| Some((reader, reader.get(started).ok()??)));
        if let Some((reader, sent)) = sent {
            if interruption::covers(reader, &sent).unwrap_or(false) {
                job.interrupt(request);
            }
        }
        self.ring();
    }

    /// The model wants an expert stopped. The receipt comes first, and then the
    /// report, at once if the expert had not begun.
    fn cancel(&self, event: &EventEnvelope) {
        let started = event.causes.first().map_or("", String::as_str);
        let number = event.payload["job"].as_u64().unwrap_or(0);
        let job = self.state().jobs.get(&number).cloned();
        let creation = job.as_ref().map(|job| job.work.started.as_str());
        // Host routing names need not equal ledger stream IDs (MainAndChildren
        // can name its main kernel independently). References belong to the ledger.
        let valid = operations::validate(
            &event.payload,
            &event.stream,
            Kind::Expert,
            Some(number),
            creation,
        );
        let reason = event.payload["reason"]
            .as_str()
            .unwrap_or("expert cancelled");
        let mut withdrawn = None;
        let mut payload = match valid {
            Err(message) => operations::failure(message),
            Ok(()) => {
                let origin = StreamRef {
                    stream: self.0.parent.clone(),
                    event: event.id.clone(),
                };
                match job.and_then(|job| Some((job.cancel(reason, Some(origin))?, job))) {
                    Some((status, job)) => {
                        withdrawn = (!job.has_begun()).then_some(job);
                        json!({"status": "ok", "result": {"job": number, "cancellation": status}})
                    }
                    None => json!({"status": "error", "error": {
                        "code": "expert.not_running", "message": "no running expert job with this number belongs to this stream",
                        "blame": "request", "retryable": false, "transient": false
                    }}),
                }
            }
        };
        payload["call"] = event.payload["call"].clone();
        let outcome = EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[started], payload);
        self.0.back.emit("outcome", outcome);
        if let Some(job) = withdrawn {
            job.report(ExpertReport::not_begun(reason));
            self.ring(); // it may be held for others
        }
    }

    /// The host is gone. Every expert gets an ending that says so, and so does
    /// every one that is asked for from now on.
    pub fn close(&self, why: &'static str) {
        let jobs = {
            let mut state = self.state();
            state.closed.get_or_insert(why);
            state.waiting.clear();
            state.jobs.drain().map(|(_, job)| job).collect::<Vec<_>>()
        };
        for job in jobs {
            job.fail(why);
        }
        self.0.post.close();
    }

    /// The conversation closes. Those at work are told to stop, and report when
    /// they have.
    pub fn shut_down(&self) {
        self.0.post.close();
        let reason = "parent host is shutting down";
        self.state().closed.get_or_insert(reason);
        for job in self.all() {
            if job.cancel(reason, None).is_some() && !job.has_begun() {
                job.report(ExpertReport::not_begun(reason));
            }
        }
    }

    pub fn follower(&self, sender: &str) -> Follower {
        Follower {
            desk: self.clone(),
            sender: sender.to_string(),
            asked: HashMap::new(),
        }
    }
}

/// Follows the ledger of the stream that sent the experts, on the thread that
/// records it.
pub(super) struct Follower {
    desk: Desk,
    /// The component that sends experts there
    sender: String,
    /// Questions as they are recorded there: whose they are, and which one of
    /// the expert's
    asked: HashMap<String, (Arc<Job>, String)>,
}

impl Follower {
    /// One event of that stream, as it is recorded.
    pub fn observe(&mut self, event: &EventEnvelope) {
        let ours = event.source == self.sender;
        match event.event_type.as_str() {
            STREAM_REQUESTED if ours => return self.desk.take(event),
            CANCEL_REQUESTED if ours => return self.desk.cancel(event),
            _ => {}
        }
        let gate = self.desk.state().gate.clone();
        match event.event_type.as_str() {
            PERMISSION_REQUESTED if ours => {
                let job = event.payload["job"].as_u64();
                let job = job.and_then(|job| self.desk.state().jobs.get(&job).cloned());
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
                    let granted = event.payload["verdict"] == "granted";
                    let why = event.reason.as_deref().unwrap_or_default();
                    job.decided(&question, granted, why, Some(event));
                }
            }
            ce::INTERRUPTED if interruption::is_stop(event) => {
                for job in self.desk.all() {
                    job.interrupt(event);
                }
                self.desk.post().let_go_now();
            }
            ce::EXTERNAL_INPUT if event.payload["channel"] == MOVE_CHANNEL => {
                let started = event.payload["started"].as_str().unwrap_or_default();
                let mut jobs = self.desk.all().into_iter();
                if let Some(job) = jobs.find(|job| job.work.started == started) {
                    job.move_to_background(event);
                }
            }
            // The kernel ends the calls that a lost component held. A question
            // of an expert is no call, so that is for this side to do.
            _ if gate.is_some_and(|gate| retired(event, &gate)) => {
                self.desk.state().gate = None;
                self.refuse_all();
            }
            _ => {}
        }
    }

    fn refuse_all(&mut self) {
        for (_, (job, question)) in self.asked.drain() {
            job.decided(&question, false, operation_policy::NOBODY_TO_ASK, None);
        }
    }
}
