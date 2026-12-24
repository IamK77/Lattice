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

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{json, Value};

use crate::components::subagent::{self, CANCEL_REQUESTED, STREAM_REQUESTED};
use crate::components::{interruption, operation_policy};
use crate::contracts::core_events as ce;
use crate::contracts::event::EventEnvelope;
use crate::kernel::host::{Injector, Kernel};
use crate::kernel::stream_host::{StreamHost, StreamTemplate};

/// Default instance name of the subagent component in a parent stream — the
/// injector every answer travels back through.
pub const SUBAGENT_INSTANCE: &str = "subagent";

/// Default instance name that speaks the first message into an expert's stream.
pub const ENTRY_INSTANCE: &str = "ui";

mod desk;
mod job;
mod limits;
mod service;
use desk::{Desk, Follower};
use job::{Begun, ExpertReport, Job};
pub use limits::Limits;
pub use service::Service;

/// A request scan advances over unrelated events without copying their bodies.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct RequestBatch {
    pub through: u64,
    pub requests: Vec<EventEnvelope>,
}

fn request_batch(reader: &crate::LogReader, from_seq: u64) -> Result<RequestBatch, String> {
    let through = reader.snapshot_end();
    let mut ids = Vec::new();
    let mut interrupted = Vec::new();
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
            match header.event_type.as_str() {
                STREAM_REQUESTED | CANCEL_REQUESTED => ids.push(header.id.clone()),
                ce::INTERRUPTED => interrupted.push((ids.len(), header.id.clone())),
                _ => {}
            }
            Ok(None)
        })
        .map_err(|e| e.to_string())?;
    // Where the person interrupted, in between: only what was asked for before
    // is concerned, so the ones before the first request do not matter.
    let requested = ids.len();
    for (later, id) in interrupted.into_iter().rev() {
        if later < requested {
            let event = reader.get(&id).map_err(|e| e.to_string())?;
            if event.is_some_and(|event| interruption::is_stop(&event)) {
                ids.insert(later, id);
            }
        }
    }
    ids.reverse();
    let requests = ids
        .into_iter()
        .map(|id| {
            reader
                .get(&id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("subagent request {id} missing from history"))
        })
        .collect::<Result<_, _>>()?;
    Ok(RequestBatch { through, requests })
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
    /// Only subagent requests in the current lifetime, from `from_seq` onward,
    /// and where the person interrupted after one.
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
    /// The model that a stream runs with now, and the thinking setting it began
    /// with. Without an answer an expert gets the model of its template.
    fn running_model(&self, _stream: &str) -> Option<Running> {
        None
    }
    /// The ledger of a stream, for what the person has set since.
    fn reader_of(&self, _stream: &str) -> Option<crate::LogReader> {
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

/// What makes the host look after its experts.
pub(crate) enum Ring {
    Look,
    Close,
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
    running: Vec<RunningJob>,
    /// The experts of each stream
    desks: HashMap<String, Desk>,
    /// For streams that cannot be followed: what is read from them goes through
    /// here, and that is only what `requests_from` gives.
    reading: HashMap<String, Follower>,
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
            running: Vec::new(),
            desks: HashMap::new(),
            reading: HashMap::new(),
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
        for parent in host.open_streams() {
            if !self.desks.contains_key(&parent) {
                self.open_desk(host, &parent);
            }
            if let Some(desk) = self.desks.get(&parent) {
                desk.runs_with(host.running_model(&parent));
                if !self.reading.contains_key(&parent) {
                    continue; // it hears of everything by itself
                }
            }
            let from = self.read_to.get(&parent).copied().unwrap_or(1);
            let batch = host
                .requests_from(&parent, from)
                .map_err(|e| format!("reading subagent requests in {parent}: {e}"))?;
            self.read_to
                .insert(parent.clone(), batch.through.saturating_add(1));
            let Some(mut follower) = self.reading.remove(&parent) else {
                continue;
            };
            for event in &batch.requests {
                follower.observe(event);
            }
            // From here on by itself, if the host can do that.
            if from == 1 {
                let slot = Arc::new(std::sync::Mutex::new(Some(follower)));
                let taken = slot.clone();
                let follow = Box::new(move |event: &EventEnvelope| {
                    let mut taken = taken.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(follower) = taken.as_mut() {
                        follower.observe(event);
                    }
                });
                if host.follow(&parent, follow) {
                    continue;
                }
                let kept = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
                follower = kept.expect("nobody else took it");
            }
            self.reading.insert(parent, follower);
        }
        self.start(host);
        Ok(())
    }

    fn open_desk(&mut self, host: &mut dyn Streams, parent: &str) {
        let Some(back) = host.injector_for(parent, &self.subagent_instance) else {
            return;
        };
        let port = format!("{}.{}", self.subagent_instance, subagent::PERMISSION_PORT);
        let gate = host.gate_behind(parent, &port);
        let desk = Desk::new(parent, back, host.reader_of(parent), gate, None);
        let follower = desk.follower(&self.subagent_instance);
        self.reading.insert(parent.to_string(), follower);
        self.desks.insert(parent.to_string(), desk);
    }

    /// Start what there is room for, in the order it was asked for.
    fn start(&mut self, host: &mut dyn Streams) {
        self.running.retain(|it| !it.thread.is_finished());
        for desk in self.desks.values().cloned().collect::<Vec<_>>() {
            while self.running.iter().filter(|it| it.job.at_work()).count() < self.limits.at_once {
                let Some(job) = desk.next() else {
                    break;
                };
                self.begin(host, &desk, job);
            }
        }
    }

    /// Start one expert: open its stream, take its kernel, and give it a thread.
    fn begin(&mut self, host: &mut dyn Streams, desk: &Desk, job: Arc<Job>) {
        let body = &job.request.payload;
        // Captured recipes are authoritative. Invalid snapshots fail rather
        // than silently falling back to today's same-named template. Neither
        // path hands the child a reader on its parent's conversation.
        let opened = match body.get("execution") {
            Some(snapshot) => host.open_captured(&job.work.child, snapshot),
            None => self.open_builtin(host, &job),
        };
        let mut kernel = match opened {
            Ok(kernel) => kernel,
            Err(problem) => {
                // A call always ends. Failing to open is an ending like any
                // other, and saying nothing would leave the round waiting on an
                // expert that was never there.
                job.report(ExpertReport::failure("ask.no_stream", &problem));
                return;
            }
        };
        let begun = Begun {
            entry: kernel.injector(&self.entry_instance),
            stop: kernel.stop_handle(),
            ledger: host.ledger_of(&job.work.child),
            limits: self.limits,
        };
        if !job.begin(begun) {
            kernel.shutdown(); // stopped while its stream was being opened
            return;
        }
        let (asking, asked, reader) = (job.clone(), desk.clone(), kernel.log().reader());
        kernel.subscribe_log(move |event| {
            asking.observe_expert(event, &reader, || asked.has_a_gate());
        });
        let timed = job.clone();
        std::thread::spawn(move || timed.watch());
        let (at_work, desk) = (job.clone(), desk.clone());
        let prompt = body["prompt"].as_str().unwrap_or_default().to_string();
        let thread = std::thread::spawn(move || {
            let _ending = Ending(&at_work, &desk);
            run_expert(kernel, &at_work, prompt);
        });
        self.running.push(RunningJob { job, thread });
    }
}

impl SubagentHost {
    /// With the model that the conversation has now, or the one it asked for.
    fn open_builtin(&self, host: &mut dyn Streams, job: &Job) -> Result<Kernel, String> {
        let work = &job.work;
        let model = job.request.payload["model"].as_str();
        let running = job.running.clone();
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
        for desk in self.desks.values() {
            desk.shut_down();
        }
    }
}

/// Whatever happens to the thread of an expert, somebody hears of it, and there
/// is room for another.
struct Ending<'a>(&'a Job, &'a Desk);
impl Drop for Ending<'_> {
    fn drop(&mut self) {
        self.0.fail("the thread that ran this expert has failed");
        self.0.finish();
        self.1.ring();
    }
}

/// Said about every expert that the host leaves behind.
const HOST_FAILED: &str = "the part of Lattice that runs experts has failed, so this expert was \
     stopped, or never began, and no other can be sent until Lattice is started again";

impl Drop for SubagentHost {
    fn drop(&mut self) {
        if std::thread::panicking() {
            for desk in self.desks.values() {
                desk.close(HOST_FAILED);
            }
        }
        self.request_shutdown();
        for running in self.running.drain(..) {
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
    job.say(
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

    fn reader_of(&self, stream: &str) -> Option<crate::LogReader> {
        match stream == self.main_id {
            true => Some(self.main.log().reader()),
            false => self.children.reader_of(stream),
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
        gate_of(self.main, port)
    }
}

/// The operation gate that an output port leads to.
fn gate_of(kernel: &Kernel, port: &str) -> Option<String> {
    let assembly = kernel.assembly();
    let decides = |instance: &str| {
        let component = &assembly.instances.get(instance)?.component;
        let manifest = kernel.component_registry().get(component)?;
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
