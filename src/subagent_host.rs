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
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::components::subagent::{self, CANCEL_REQUESTED, STREAM_REQUESTED};
use crate::components::{interruption, operation_policy};
use crate::contracts::core_events as ce;
use crate::contracts::event::{EventDraft, EventEnvelope};
use crate::kernel::host::{Injector, Kernel};
use crate::kernel::stream_host::StreamHost;

/// Default instance name of the subagent component in a parent stream — the
/// injector every answer travels back through.
pub const SUBAGENT_INSTANCE: &str = "subagent";

/// Default instance name that speaks the first message into an expert's stream.
pub const ENTRY_INSTANCE: &str = "ui";

mod job;
use job::{ExpertReport, Job, JobState, Jobs, Work};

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

    fn ledger_of(&self, stream: &str) -> Option<String> {
        self.ledger_for(stream).map(|p| p.display().to_string())
    }

    fn injector_for(&self, stream: &str, instance: &str) -> Option<Injector> {
        self.injector(stream, instance)
    }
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
        }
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
                    let stopped = batch.stopped.contains(&event.id);
                    self.begin(host, &parent, &event.payload, &started, stopped);
                }
            }
        }
        Ok(())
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
        let creation = self
            .running
            .get(&(parent.to_string(), job))
            .map(|running| running.job.work.started.as_str());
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
        let status = self
            .running
            .get(&(parent.to_string(), job))
            .and_then(|running| {
                let origin = crate::StreamRef {
                    stream: parent.to_string(),
                    event: event.id.clone(),
                };
                running.job.cancel(reason, Some(origin))
            });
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
    }

    /// Start one expert: open its stream, take its kernel, and give it a thread.
    /// `stopped`: the person interrupted after asking for it.
    fn begin(
        &mut self,
        host: &mut dyn Streams,
        parent: &str,
        body: &Value,
        started: &str,
        stopped: bool,
    ) {
        let (Some(job), Some(expert), Some(prompt)) = (
            body["job"].as_u64(),
            body["expert"].as_str(),
            body["prompt"].as_str(),
        ) else {
            return;
        };
        let work = Work {
            job,
            background: body["background"].as_bool().unwrap_or(true),
            call: body["call"].clone(),
            started: started.to_string(),
            parent: parent.to_string(),
            child: format!("{parent}-sub-{job}"),
            expert: expert.to_string(),
        };
        // The answer travels back through the requesting component's own port,
        // so no assembly has to know this file exists.
        let Some(back) = host.injector_for(parent, &self.subagent_instance) else {
            return;
        };
        if stopped && !work.background {
            let reason = "the user interrupted before the expert began";
            work.report(&back, None, ExpertReport::cancelled(reason));
            return;
        }
        // Captured recipes are authoritative. Invalid snapshots fail rather
        // than silently falling back to today's same-named template. Neither
        // path hands the child a reader on its parent's conversation.
        let opened = match body.get("execution") {
            Some(snapshot) => host.open_captured(&work.child, snapshot),
            None => host.open_detached(&work.child, expert),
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
        let job = Arc::new(Job::new(work, back, entry, ledger, kernel.stop_handle()));
        if let Some(jobs) = &jobs {
            jobs.add(&job);
        }
        let (asking, reader) = (job.clone(), kernel.log().reader());
        kernel.subscribe_log(move |event| {
            let can_ask = || jobs.as_ref().is_some_and(Jobs::have_a_gate);
            asking.observe_expert(event, &reader, can_ask);
        });
        let at_work = job.clone();
        let thread = std::thread::spawn(move || run_expert(kernel, &at_work, prompt));
        self.running.insert(
            (parent.to_string(), job.work.job),
            RunningJob { job, thread },
        );
    }
}

impl SubagentHost {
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
    let answer = run_expert_turn(&mut kernel, &job.state, |_| {
        wake_rx.as_ref().is_some_and(|rx| rx.recv().is_ok())
    });

    // Seal the completion/cancellation race before closing the kernel. An
    // accepted cancellation is consumed even if the answer just won dispatch.
    let cancellation = job.finish();
    if cancellation.is_some() {
        let _ = kernel.run_until_quiescent();
    }
    let log = kernel.shutdown();
    let mut report = if let Some(reason) = cancellation {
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
    state: &Mutex<JobState>,
    mut wait_for_input: impl FnMut(&Kernel) -> bool,
) -> Result<ExpertReport, String> {
    loop {
        kernel.withhold(crate::models::withheld_from_components());
        let dispatched = kernel.run_until_quiescent();
        if let Some(reason) = job::cancellation(state) {
            return Ok(ExpertReport::cancelled(&reason));
        }
        dispatched.map_err(|e| e.to_string())?;
        if kernel
            .log()
            .reader()
            .any_header(|e| e.event_type == ce::TURN_COMPLETED)
            .map_err(|error| error.to_string())?
        {
            return kernel
                .log()
                .reader()
                .scan_back_types(&[ce::OUTPUT_REPLY], |event, _| {
                    Ok(Some(ExpertReport::from_reply(event)))
                })
                .map(|reply| {
                    reply.unwrap_or_else(|| {
                        ExpertReport::failure(
                            "ask.no_reply",
                            "expert turn completed without a reply",
                        )
                    })
                })
                .map_err(|e| e.to_string());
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
