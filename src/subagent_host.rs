//! The host-side half of handing work to a subagent: it opens the streams the
//! in-stream half asks for, hands each one a thread, and lets it answer on its
//! own.
//!
//! The split into halves is forced, not chosen. A component cannot open a
//! stream — only whoever holds the `StreamHost` can, and the kernel does not
//! know a `StreamHost` exists. Letting the component open one would mean
//! handing it a `StreamHost` through the kernel, which is precisely the hook
//! the core refuses to keep for anybody. So the component asks by emitting an
//! event and this half answers, which buys the thing that made those two real
//! runs auditable afterwards: the request and the answer are both on the
//! ledger, causally joined. This file could be deleted without the core
//! noticing.
//!
//! An expert is a stream template registered under the expert's name. What an
//! expert may do is therefore not a claim it makes but the set of components
//! in it: an expert that only reads has no writing component to reach for.
//!
//! **Each expert runs on a thread of its own and reports by injecting.** That
//! is the same path a finished background command travels, and it is what
//! makes "background" mean anything: the turn that handed the work over ends
//! immediately, the person gets their prompt back, and several experts run at
//! once because nothing is taking turns. Running them on the
//! host's thread would freeze the conversation for as long as the work took —
//! no typing, no interrupting — which is exactly what background is not.
//!
//! An expert answers once and is gone. There is no asking it a follow-up: that
//! is what you do with a peer, not with something you sent. What it did stays
//! readable — its ledger is a file, and the answer says where.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use serde_json::{json, Value};

use crate::components::subagent::{self, CANCEL_REQUESTED, STREAM_REQUESTED};
use crate::components::{interruption, operation_policy};
use crate::contracts::core_events as ce;
use crate::contracts::event::{EventDraft, EventEnvelope};
use crate::kernel::host::{Injector, Kernel};
use crate::kernel::stream_host::{StreamHost, StreamTemplate};

/// Default instance name of the subagent component in a parent stream — the
/// injector every answer travels back through.
pub const SUBAGENT_INSTANCE: &str = "subagent";

/// Default instance name that speaks the first message into an expert's stream.
pub const ENTRY_INSTANCE: &str = "ui";

mod job;
mod limits;
use job::{ExpertReport, Job, Jobs, Work};
pub use limits::Limits;

/// A request scan advances over unrelated events without copying their bodies.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct RequestBatch {
    pub through: u64,
    pub requests: Vec<EventEnvelope>,
    /// Which of them the person interrupted before they were read here.
    #[serde(default)]
    pub stopped: Vec<String>,
}

fn request_batch(reader: &crate::LogReader, from_seq: u64) -> Result<RequestBatch, String> {
    let through = reader.snapshot_end();
    let mut ids = Vec::new();
    reader
        .scan_back_headers(|header, _| {
            if header.seq > through {
                return Ok(None);
            }
            // Stop at the lifetime boundary rather than traversing old lives
            // and then discarding them. Restart appends this boundary itself.
            if header.seq < from_seq
                || (header.event_type == ce::STREAM_RESUMED && header.source == "core")
            {
                return Ok(Some(()));
            }
            if matches!(
                header.event_type.as_str(),
                STREAM_REQUESTED | CANCEL_REQUESTED
            ) {
                ids.push(header.id.clone());
            }
            Ok(None)
        })
        .map_err(|e| e.to_string())?;
    ids.reverse();
    let requests: Vec<EventEnvelope> = ids
        .into_iter()
        .map(|id| {
            reader
                .get(&id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("subagent request {id} missing from history"))
        })
        .collect::<Result<_, _>>()?;
    let mut stopped = Vec::new();
    for request in &requests {
        // Only an expert that is waited for: one in the background is not
        // stopped by an interruption, whether it has begun or not.
        if request.event_type != STREAM_REQUESTED || request.payload["background"] != false {
            continue;
        }
        let Some(sent) = request.causes.first() else {
            continue;
        };
        let sent = reader.get(sent).map_err(|e| e.to_string())?;
        if let Some(sent) = sent {
            if interruption::covers(reader, &sent).map_err(|e| e.to_string())? {
                stopped.push(request.id.clone());
            }
        }
    }
    Ok(RequestBatch {
        through,
        requests,
        stopped,
    })
}

/// What this half needs from whatever is holding the streams.
///
/// A trait and not `StreamHost` directly because the two hosts hold their
/// streams differently: the TUI keeps its conversation in a kernel it drives
/// itself, and the daemon gives each attached stream a thread. Neither should
/// have to change how it runs its own conversation in order to gain subagents.
pub trait Streams {
    /// Streams whose ledgers should be watched for requests.
    fn open_streams(&self) -> Vec<String>;
    /// Only subagent requests in the current lifetime, from `from_seq` onward.
    /// The cursor covers unrelated events too; a closed stream returns an empty batch.
    fn requests_from(&self, stream: &str, from_seq: u64) -> Result<RequestBatch, String>;
    /// Open a stream and hand its kernel straight over. Detached, because an
    /// expert runs on its own thread — the host never drives it.
    fn open_detached(&mut self, stream: &str, template: &str) -> Result<Kernel, String>;
    /// A captured request must never fall back to a mutable named template.
    fn open_captured(&mut self, _stream: &str, _snapshot: &Value) -> Result<Kernel, String> {
        Err("this host does not support captured expert execution".into())
    }
    /// Where that stream's record is written, so the answer can say where to
    /// go and read what it did.
    fn ledger_of(&self, stream: &str) -> Option<String>;
    /// An injector bound to one instance in a stream, owned, so it can be moved
    /// onto the expert's thread and used when the work is done.
    fn injector_for(&self, stream: &str, instance: &str) -> Option<Injector>;
    /// Have `follow` called with every event of that stream from now on, as it
    /// is recorded. A host that cannot do this says no, and its experts are
    /// refused every command they would have to ask for.
    fn follow(&mut self, _stream: &str, _follow: Box<dyn FnMut(&EventEnvelope) + Send>) -> bool {
        false
    }
    /// The model that a stream runs with now, and its thinking setting. Without
    /// an answer an expert gets the model of its template.
    fn running_model(&self, _stream: &str) -> Option<Running> {
        None
    }
    /// Open a stream from a template that was made for it.
    fn open_made(&mut self, _stream: &str, _template: StreamTemplate) -> Result<Kernel, String> {
        Err("this host cannot open an expert with another model".into())
    }
    /// The operation gate that this output port of a stream leads to, if any.
    fn gate_behind(&self, _stream: &str, _port: &str) -> Option<String> {
        None
    }
}

impl Streams for StreamHost {
    fn open_streams(&self) -> Vec<String> {
        self.open_stream_ids()
    }

    fn requests_from(&self, stream: &str, from_seq: u64) -> Result<RequestBatch, String> {
        self.kernel(stream)
            .map(|k| request_batch(&k.log().reader(), from_seq))
            .transpose()
            .map(|batch| batch.unwrap_or_default())
    }

    fn open_detached(&mut self, stream: &str, template: &str) -> Result<Kernel, String> {
        self.withhold(crate::models::withheld_from_components());
        self.open(stream, template).map_err(|e| e.to_string())?;
        self.take(stream)
            .ok_or_else(|| format!("{stream} vanished after opening"))
    }

    fn open_captured(&mut self, stream: &str, snapshot: &Value) -> Result<Kernel, String> {
        let execution: crate::experts::execution::Execution =
            serde_json::from_value(snapshot.clone()).map_err(|error| error.to_string())?;
        self.withhold(crate::models::withheld_from_components());
        execution.open(stream, self.ledger_for(stream), self.kernel_options(stream))
    }

    fn open_made(&mut self, stream: &str, template: StreamTemplate) -> Result<Kernel, String> {
        self.withhold(crate::models::withheld_from_components());
        let mut options = self.kernel_options(stream);
        options.stream = Some(stream.into());
        options.log_file = self.ledger_for(stream);
        // The keys of the model it was made for may be new to this host.
        for instance in template.assembly.instances.values() {
            let config = instance.config.as_ref();
            let name = config.and_then(|config| config["apiKeyEnv"].as_str());
            if let Some(name) = name.filter(|name| !name.is_empty()) {
                crate::models::withhold_from(&mut options, name);
            }
        }
        let StreamTemplate {
            registry,
            mut factories,
            assembly,
        } = template;
        Kernel::start(&assembly, &registry, &mut factories, options)
            .map_err(|error| error.to_string())
    }

    fn ledger_of(&self, stream: &str) -> Option<String> {
        self.ledger_for(stream).map(|p| p.display().to_string())
    }

    fn injector_for(&self, stream: &str, instance: &str) -> Option<Injector> {
        self.injector(stream, instance)
    }
}

/// A model from the catalog, and how much it is to think.
pub type Running = (crate::models::Entry, Option<Value>);

/// Makes the assembly of a built-in expert for a model. Experts that the user
/// defined come with theirs.
pub type Recipe = Box<dyn Fn(&str, &Running) -> Result<StreamTemplate, String> + Send>;

/// A request that waits until another expert is done.
struct Queued {
    parent: String,
    request: EventEnvelope,
    stopped: bool,
    /// The model of the conversation when the request was made
    running: Option<Running>,
}

struct RunningJob {
    job: Arc<Job>,
    thread: std::thread::JoinHandle<()>,
}

pub struct SubagentHost {
    subagent_instance: String,
    entry_instance: String,
    /// How far each stream's ledger has been read. Without this every poll
    /// would re-read the whole ledger and hand out every request ever made a
    /// second time — a request stays on the record forever, and the record
    /// cannot express "this one has been taken".
    read_to: HashMap<String, u64>,
    running: HashMap<(String, u64), RunningJob>,
    /// The experts at work for each stream, for what follows its ledger. A
    /// stream that cannot be followed is here, too, with `None`.
    followed: HashMap<String, Option<Jobs>>,
    queue: VecDeque<Queued>,
    limits: Limits,
    recipe: Option<Recipe>,
}

impl Default for SubagentHost {
    fn default() -> Self {
        Self::new()
    }
}

impl SubagentHost {
    pub fn new() -> Self {
        Self {
            subagent_instance: SUBAGENT_INSTANCE.to_string(),
            entry_instance: ENTRY_INSTANCE.to_string(),
            read_to: HashMap::new(),
            running: HashMap::new(),
            followed: HashMap::new(),
            queue: VecDeque::new(),
            limits: Limits::default(),
            recipe: None,
        }
    }

    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Without one, built-in experts run as their templates say.
    pub fn with_recipe(mut self, recipe: Option<Recipe>) -> Self {
        self.recipe = recipe;
        self
    }

    pub fn with_instances(mut self, subagent: impl Into<String>, entry: impl Into<String>) -> Self {
        self.subagent_instance = subagent.into();
        self.entry_instance = entry.into();
        self
    }

    /// Hand out every request that has appeared since the last pass.
    ///
    /// Returns without waiting for anything: each expert is now running on its
    /// own thread and will report by injecting into the stream that sent it.
    pub fn poll(&mut self, host: &mut dyn Streams) -> Result<(), String> {
        self.running.retain(|_, job| !job.thread.is_finished());
        for parent in host.open_streams() {
            self.follow(host, &parent);
            let from = self.read_to.get(&parent).copied().unwrap_or(1);
            let batch = host
                .requests_from(&parent, from)
                .map_err(|e| format!("reading subagent requests in {parent}: {e}"))?;
            self.read_to
                .insert(parent.clone(), batch.through.saturating_add(1));

            for event in batch
                .requests
                .iter()
                .filter(|e| e.source == self.subagent_instance)
                .collect::<Vec<_>>()
            {
                let started = event.causes.first().cloned().unwrap_or_default();
                if event.event_type == CANCEL_REQUESTED {
                    self.cancel(host, &parent, event, &started);
                } else {
                    self.queue.push_back(Queued {
                        parent: parent.clone(),
                        stopped: batch.stopped.contains(&event.id),
                        request: event.clone(),
                        running: host.running_model(&parent),
                    });
                }
            }
        }
        self.start_queued(host);
        Ok(())
    }

    /// Start what there is room for, in the order it was asked for. What the
    /// person stopped in the meantime needs no room: it only gets its ending.
    fn start_queued(&mut self, host: &mut dyn Streams) {
        let mut waiting: VecDeque<Queued> = VecDeque::new();
        while let Some(queued) = self.queue.pop_front() {
            let jobs = self.followed.get(&queued.parent);
            let stopped = queued.stopped
                || queued.request.payload["background"] == false
                    && jobs
                        .and_then(Option::as_ref)
                        .is_some_and(|jobs| jobs.stopped_since(queued.request.seq));
            let at_work = || self.running.values().filter(|it| it.job.at_work()).count();
            if stopped || waiting.is_empty() && at_work() < self.limits.at_once {
                self.begin(host, &queued, stopped);
            } else {
                waiting.push_back(queued);
            }
        }
        self.queue = waiting;
    }

    /// Answers and interruptions must not wait until the stream is quiet, which
    /// it is not while it runs a command of its own. So they are taken from the
    /// ledger at the moment they are recorded.
    fn follow(&mut self, host: &mut dyn Streams, parent: &str) {
        if self.followed.contains_key(parent) {
            return;
        }
        let port = format!("{}.{}", self.subagent_instance, subagent::PERMISSION_PORT);
        let jobs = Jobs::new(host.gate_behind(parent, &port));
        let mut follower = jobs.follower(&self.subagent_instance);
        let followed = host.follow(parent, Box::new(move |event| follower.observe(event)));
        self.followed
            .insert(parent.to_string(), followed.then_some(jobs));
    }

    fn cancel(&mut self, host: &dyn Streams, parent: &str, event: &EventEnvelope, started: &str) {
        let Some(back) = host.injector_for(parent, &self.subagent_instance) else {
            return;
        };
        let job = event.payload["job"].as_u64().unwrap_or(0);
        let queued = self
            .queue
            .iter()
            .position(|queued| queued.parent == parent && queued.request.payload["job"] == job);
        let creation = match queued {
            Some(at) => self.queue[at].request.causes.first().map(String::as_str),
            None => self
                .running
                .get(&(parent.to_string(), job))
                .map(|running| running.job.work.started.as_str()),
        };
        // Host routing names need not equal ledger stream IDs (MainAndChildren
        // can name its main kernel independently). References belong to the ledger.
        if let Err(message) = crate::background_aliases::operations::validate(
            &event.payload,
            &event.stream,
            crate::background_aliases::Kind::Expert,
            Some(job),
            creation,
        ) {
            let mut payload = crate::background_aliases::operations::failure(message);
            payload["call"] = event.payload["call"].clone();
            back.emit(
                "outcome",
                EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[started], payload),
            );
            return;
        }
        let reason = event.payload["reason"]
            .as_str()
            .unwrap_or("expert cancelled");
        // It has not begun, so its report can come at once, after the receipt.
        let withdrawn = queued.and_then(|at| self.queue.remove(at));
        let status = self
            .running
            .get(&(parent.to_string(), job))
            .and_then(|running| {
                let origin = crate::StreamRef {
                    stream: parent.to_string(),
                    event: event.id.clone(),
                };
                running.job.cancel(reason, Some(origin))
            })
            .or(withdrawn.is_some().then_some("requested"));
        let mut payload = match status {
            Some(status) => json!({"status": "ok", "result": {"job": job, "cancellation": status}}),
            None => json!({"status": "error", "error": {
                "code": "expert.not_running", "message": "no running expert job with this number belongs to this stream",
                "blame": "request", "retryable": false, "transient": false
            }}),
        };
        payload["call"] = event.payload["call"].clone();
        back.emit(
            "outcome",
            EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[started], payload),
        );
        if let Some(queued) = withdrawn {
            let started = queued.request.causes.first().cloned().unwrap_or_default();
            if let Some(work) = Work::of(parent, &queued.request.payload, &started) {
                work.report(&back, None, ExpertReport::not_begun(reason));
            }
        }
    }

    /// Start one expert: open its stream, take its kernel, and give it a thread.
    /// `stopped`: the person interrupted after asking for it.
    fn begin(&mut self, host: &mut dyn Streams, queued: &Queued, stopped: bool) {
        let (parent, body) = (queued.parent.as_str(), &queued.request.payload);
        let started = queued.request.causes.first().map_or("", String::as_str);
        let Some(work) = Work::of(parent, body, started) else {
            return;
        };
        let prompt = body["prompt"].as_str().unwrap_or_default();
        // The answer travels back through the requesting component's own port,
        // so no assembly has to know this file exists.
        let Some(back) = host.injector_for(parent, &self.subagent_instance) else {
            return;
        };
        if stopped && !work.background {
            let reason = "the user interrupted before the expert began";
            work.report(&back, None, ExpertReport::not_begun(reason));
            return;
        }
        // Captured recipes are authoritative. Invalid snapshots fail rather
        // than silently falling back to today's same-named template. Neither
        // path hands the child a reader on its parent's conversation.
        let opened = match body.get("execution") {
            Some(snapshot) => host.open_captured(&work.child, snapshot),
            None => self.open_builtin(host, &work, queued),
        };
        let mut kernel = match opened {
            Ok(kernel) => kernel,
            Err(problem) => {
                // A call always ends. Failing to open is an ending like any
                // other, and saying nothing would leave the round waiting on an
                // expert that was never there.
                let report = ExpertReport::failure("ask.no_stream", &problem);
                work.report(&back, None, report);
                return;
            }
        };
        let entry = kernel.injector(&self.entry_instance);
        let ledger = host.ledger_of(&work.child);
        let prompt = prompt.to_string();
        let jobs = self.followed.get(parent).cloned().flatten();
        let job = Arc::new(Job::new(
            work,
            back,
            entry,
            ledger,
            kernel.stop_handle(),
            self.limits,
        ));
        if let Some(jobs) = &jobs {
            jobs.add(&job);
        }
        let (asking, reader) = (job.clone(), kernel.log().reader());
        kernel.subscribe_log(move |event| {
            let can_ask = || jobs.as_ref().is_some_and(Jobs::have_a_gate);
            asking.observe_expert(event, &reader, can_ask);
        });
        let timed = job.clone();
        std::thread::spawn(move || timed.watch());
        let at_work = job.clone();
        let thread = std::thread::spawn(move || run_expert(kernel, &at_work, prompt));
        self.running.insert(
            (parent.to_string(), job.work.job),
            RunningJob { job, thread },
        );
    }
}

impl SubagentHost {
    /// With the model that the conversation has now, or the one it asked for.
    fn open_builtin(
        &self,
        host: &mut dyn Streams,
        work: &Work,
        queued: &Queued,
    ) -> Result<Kernel, String> {
        let model = queued.request.payload["model"].as_str();
        let running = queued.running.clone();
        let (recipe, chosen) = match (&self.recipe, model, running) {
            (Some(recipe), None, Some(running)) => (recipe, running),
            (_, None, _) => return host.open_detached(&work.child, &work.expert),
            (None, Some(_), _) => {
                return Err("this host cannot send an expert with another model".into())
            }
            (Some(recipe), Some(id), running) => {
                // It was there when the call was made, or the conversation opened.
                let usable = crate::models::usable();
                let Some(entry) = usable.iter().find(|entry| entry.id == id).cloned() else {
                    let names: Vec<_> = usable.iter().map(|entry| entry.id.as_str()).collect();
                    let names = names.join(", ");
                    return Err(format!(
                        "there is no model named {id} with a key now; there are: {names}"
                    ));
                };
                // Another model may not know this level. Its own default is
                // better than a guess at what comes closest.
                let level = running.and_then(|(running, level)| {
                    let same = entry.same_configuration(&running);
                    level.filter(|level| match level.as_str() {
                        _ if same => true,
                        Some(level) => entry.effort_rungs().iter().any(|rung| rung == level),
                        None => true,
                    })
                });
                (recipe, (entry, level))
            }
        };
        host.open_made(&work.child, recipe(&work.expert, &chosen)?)
    }

    /// Signal all children before waiting for any one of them.
    pub fn request_shutdown(&self) {
        for running in self.running.values() {
            running.job.cancel("parent host is shutting down", None);
        }
    }
}

impl Drop for SubagentHost {
    fn drop(&mut self) {
        self.request_shutdown();
        for (_, running) in self.running.drain() {
            let _ = running.thread.join();
        }
    }
}

#[cfg(test)]
mod audit_tests;

/// Run an expert to its answer, report, and let its stream go.
fn run_expert(mut kernel: Kernel, job: &Job, prompt: String) {
    // The first thing said in a stream is its root event, and origin is what
    // ties it back to the conversation that asked for it. The kernel
    // deliberately does not check this link, so where nobody writes it there
    // simply is none.
    job.entry.emit(
        "user",
        StreamHost::derived_root(
            ce::USER_MESSAGE,
            &job.work.parent,
            &job.work.started,
            json!({"text": prompt}),
        ),
    );

    let wake_rx = kernel.take_wake_receiver();
    let answer = run_expert_turn(&mut kernel, job, |_| {
        wake_rx.as_ref().is_some_and(|rx| rx.recv().is_ok())
    });

    // Seal the completion/cancellation race before closing the kernel. An
    // accepted cancellation is consumed even if the answer just won dispatch.
    let cancellation = job.finish();
    if cancellation.is_some() {
        let _ = kernel.run_until_quiescent();
    }
    let log = kernel.shutdown();
    let mut report = if job.ended_at_limit() {
        ExpertReport::last_words(&log.reader())
    } else if let Some(reason) = cancellation {
        ExpertReport::cancelled(&reason)
    } else {
        answer.unwrap_or_else(|error| ExpertReport::failure("ask.execution_failed", &error))
    };
    // A reply keeps its exact origin. A host failure, missing reply, or accepted
    // cancellation still points at the final recorded state of the child.
    if report.origin.is_none() {
        report.origin = log.reader().latest_id();
    }
    // The report is sent after shutdown, not merely on accepting a cancellation,
    // unless the person interrupted: then the parent has had its answer already.
    job.report(report);
}

fn run_expert_turn(
    kernel: &mut Kernel,
    job: &Job,
    mut wait_for_input: impl FnMut(&Kernel) -> bool,
) -> Result<ExpertReport, String> {
    loop {
        kernel.withhold(crate::models::withheld_from_components());
        let dispatched = kernel.run_until_quiescent();
        if let Some(reason) = job::cancellation(&job.state) {
            return Ok(ExpertReport::cancelled(&reason));
        }
        dispatched.map_err(|e| e.to_string())?;
        if kernel
            .log()
            .reader()
            .any_header(|e| e.event_type == ce::TURN_COMPLETED)
            .map_err(|error| error.to_string())?
        {
            let answer = job.answer(&kernel.log().reader());
            if let Some(answer) = answer.map_err(|e| e.to_string())? {
                return Ok(answer);
            }
        }
        if kernel.is_stopping() {
            return Err("expert stream stopped before producing a reply".into());
        }
        // Quiescence is not completion: handed-off work can inject later.
        // The host wake also carries cancellation, so an idle expert remains
        // cancellable without polling or depending on a particular loop type.
        if !wait_for_input(kernel) {
            return Ok(ExpertReport::failure(
                "ask.no_reply",
                "expert input closed before producing a reply",
            ));
        }
    }
}

/// A `Streams` view for a host that drives ONE stream itself and keeps the
/// its streams somewhere else.
///
/// This is the shape both hosts are in. Neither should have to become a
/// `StreamHost` to gain subagents — so the conversation stays where it is, and
/// the `StreamHost` beside it is used only as a factory: streams are opened
/// from it and taken straight out onto their own threads.
pub struct MainAndChildren<'a> {
    /// The stream id the conversation goes by
    pub main_id: &'a str,
    pub main: &'a mut Kernel,
    pub children: &'a mut StreamHost,
}

impl Streams for MainAndChildren<'_> {
    fn open_streams(&self) -> Vec<String> {
        // Only the conversation: an expert's stream leaves the host the moment
        // it opens, and an expert cannot hand work on anyway.
        vec![self.main_id.to_string()]
    }

    fn requests_from(&self, stream: &str, from_seq: u64) -> Result<RequestBatch, String> {
        if stream == self.main_id {
            return request_batch(&self.main.log().reader(), from_seq);
        }
        self.children.requests_from(stream, from_seq)
    }

    fn open_detached(&mut self, stream: &str, template: &str) -> Result<Kernel, String> {
        if stream == self.main_id {
            // A child id colliding with the conversation would take it over.
            return Err(format!("{stream} is the conversation itself"));
        }
        self.children.open_detached(stream, template)
    }

    fn open_captured(&mut self, stream: &str, snapshot: &Value) -> Result<Kernel, String> {
        if stream == self.main_id {
            return Err(format!("{stream} is the conversation itself"));
        }
        self.children.open_captured(stream, snapshot)
    }

    fn ledger_of(&self, stream: &str) -> Option<String> {
        self.children.ledger_of(stream)
    }

    fn injector_for(&self, stream: &str, instance: &str) -> Option<Injector> {
        if stream == self.main_id {
            return Some(self.main.injector(instance));
        }
        self.children.injector_for(stream, instance)
    }

    fn follow(&mut self, stream: &str, follow: Box<dyn FnMut(&EventEnvelope) + Send>) -> bool {
        if stream == self.main_id {
            self.main.subscribe_log(follow);
            return true;
        }
        self.children.follow(stream, follow)
    }

    fn running_model(&self, stream: &str) -> Option<Running> {
        match stream == self.main_id {
            true => crate::session::present_model(self.main),
            false => self.children.running_model(stream),
        }
    }

    fn open_made(&mut self, stream: &str, template: StreamTemplate) -> Result<Kernel, String> {
        if stream == self.main_id {
            return Err(format!("{stream} is the conversation itself"));
        }
        self.children.open_made(stream, template)
    }

    fn gate_behind(&self, stream: &str, port: &str) -> Option<String> {
        if stream != self.main_id {
            return self.children.gate_behind(stream, port);
        }
        let assembly = self.main.assembly();
        let decides = |instance: &str| {
            let component = &assembly.instances.get(instance)?.component;
            let manifest = self.main.component_registry().get(component)?;
            let mut events = manifest.outputs.iter().flat_map(|port| &port.events);
            events
                .any(|event| event == operation_policy::DECISION)
                .then(|| instance.to_string())
        };
        // Something may listen there that does not decide.
        let wires = assembly.wires.iter().filter(|wire| wire.from == port);
        wires
            .filter_map(|wire| wire.to.rsplit_once('.'))
            .find_map(|(instance, _)| decides(instance))
    }
}
