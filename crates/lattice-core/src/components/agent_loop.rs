use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::contracts::component::{ComponentManifest, PortDecl, RuntimeKind, DEFERRED_DISPATCHER};
use crate::contracts::core_events as ce;
use crate::contracts::event::{EventDraft, EventEnvelope, EventTypeDecl};
use crate::kernel::host::{Component, Ctx};

#[path = "agent_loop_finish.rs"]
mod finish;
#[path = "minimal_loop_material.rs"]
mod material_store;
#[path = "minimal_loop_model.rs"]
mod model_outcome;
#[path = "minimal_loop_recovery.rs"]
mod recovery;

#[cfg(test)]
#[path = "agent_loop_call_tests.rs"]
mod call_tests;
#[cfg(test)]
#[path = "minimal_loop_paging_tests.rs"]
mod paging_tests;
#[cfg(test)]
#[path = "minimal_loop_tests.rs"]
mod tests;

#[cfg(test)]
use crate::components::minimal_loop::MinimalLoop;

pub const WAITING: &str = "loop.waiting";

pub(super) fn manifest(name: &str) -> ComponentManifest {
    ComponentManifest {
        name: name.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        runtime: RuntimeKind::Inproc,
        entry: format!("builtin:{name}"),
        inputs: vec![
            PortDecl::new("input", &[ce::USER_MESSAGE, ce::WAKE]),
            PortDecl::new("model", &[ce::MODEL_CALL_COMPLETED]),
            PortDecl::new("tools", &[ce::TOOL_EXEC_COMPLETED]),
            // A call this round is waiting on that will never finish: the
            // component holding it died, or nothing provides that tool. The
            // kernel delivers this to whoever witnessed the request, so no
            // wire carries it and no assembly has to remember one.
            PortDecl::new("faults", &[ce::INTERRUPTED]),
        ],
        outputs: vec![
            PortDecl::new("ask", &[ce::MODEL_CALL_STARTED]),
            PortDecl::new("run", &[ce::TOOL_EXEC_STARTED]),
            PortDecl::new("out", &[ce::OUTPUT_REPLY, ce::TURN_COMPLETED]),
            PortDecl::new("state", &[WAITING]),
        ],
        events: vec![
            EventTypeDecl::decision(WAITING, "The loop yields until new input arrives")
                .with_schema(json!({"type": "object"})),
        ],
        default_wiring: Vec::new(),
        capabilities: None,
        implements: Vec::new(),
        tools: Vec::new(),
        prompt: None,
        handle_timeout_ms: None,
        ..Default::default()
    }
}

/// Shared execution lifecycle: material, call ownership, tool joins and input
/// delivery. Workflow policies live in components, never in the kernel.
/// The `minimal-loop` component is this lifecycle with ReAct behavior.
pub struct AgentLoop {
    model: String,
    /// Tool declarations offered to the model on every call (from config)
    tools: Vec<Value>,
    /// Live material only changes on this instance's actual deliveries.
    parts: material_store::Store,
    /// Independent historical projection for restart, never live input.
    material: recovery::Material,
    material_through: u64,
    /// Historical seed of the live view; repair can republish those immutable
    /// pages without admitting later undelivered input into this instance.
    material_base: Option<u64>,
    material_saved: u64,
    material_source: Option<crate::kernel::log::ReaderIdentity>,
    /// WHICH tool calls the current round still waits for, by call id, and how
    /// many with each: some services give one id to several calls of an answer.
    ///
    /// A count could not tell one call from another, so a duplicate or late
    /// result counted as progress, and — worse — "have all my results
    /// arrived?" was trivially TRUE whenever the count was zero, so a stray
    /// result outside any round fired a fresh model call on top of an
    /// unanswered one.
    pending_calls: std::collections::HashMap<String, usize>,
    /// How many calls in this round carried no id at all. The contract allows
    /// it, and a result for one cannot be matched to anything — so those, and
    /// only those, fall back to being counted.
    pending_unnamed: usize,
    /// Tool-completed event ids gathered this round; they jointly cause the
    /// next model call (a causal join)
    gathered: Vec<String>,
    /// Park only when every tool result is a successful waiting receipt.
    /// Any ordinary result is fresh information and should reach the model.
    only_wait_receipts: bool,
    /// A model call is out and its answer has not come back. Asking again now
    /// would put a second assistant turn on the record before the first was
    /// answered — the shape that makes a conversation unsendable.
    awaiting_model: Option<model_outcome::PendingModel>,
    /// Inputs not consumed by a model request yet. Keep their identities, not
    /// just a boolean: an interjection must become a cause of the next ask.
    unseen_inputs: Vec<String>,
    /// Inputs supporting the active work, separate from historical material.
    /// Tool continuations retain them; a final reply or parked wait ends them.
    work_inputs: Vec<String>,
    /// Whether `parts` has been rebuilt from the ledger. The ledger survives
    /// a restart; component memory does not — on the first delivery the loop
    /// re-derives its material list from the record (it IS just pointers, so
    /// the ledger is its natural backing store).
    rebuilt: bool,
    finish: finish::Finish,
}

impl AgentLoop {
    pub fn from_config(config: Option<&Value>) -> Self {
        let model = config
            .and_then(|c| c.get("model"))
            .and_then(Value::as_str)
            .unwrap_or("scripted")
            .to_string();
        let tools = config
            .and_then(|c| c.get("tools"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Self {
            model,
            tools,
            parts: material_store::Store::default(),
            material_source: None,
            material: recovery::Material::default(),
            material_through: 0,
            material_base: None,
            material_saved: 0,
            pending_calls: std::collections::HashMap::new(),
            pending_unnamed: 0,
            gathered: Vec::new(),
            only_wait_receipts: false,
            awaiting_model: None,
            unseen_inputs: Vec::new(),
            work_inputs: Vec::new(),
            rebuilt: false,
            finish: finish::Finish::from_config(config),
        }
    }

    fn material_input(&self) -> std::io::Result<Value> {
        let mut hasher = Sha256::new();
        let mut parts = Vec::new();
        self.parts.visit(|id| {
            hasher.update(id.as_bytes());
            hasher.update(b"\n");
            parts.push(json!({"event": id}));
        })?;
        Ok(json!({"parts": parts, "fingerprint": format!("sha256:{:x}", hasher.finalize())}))
    }

    fn settle_model(
        &mut self,
        event: &EventEnvelope,
        reader: &crate::LogReader,
    ) -> std::io::Result<bool> {
        let Some(pending) = &self.awaiting_model else {
            return Ok(false);
        };
        if !pending.ends(reader, event)? {
            return Ok(false);
        }
        self.awaiting_model = None;
        Ok(true)
    }

    /// Whether this round is still waiting on any tool result.
    fn round_open(&self) -> bool {
        !self.pending_calls.is_empty() || self.pending_unnamed > 0
    }

    /// One of the calls with this id has ended. False if none was open.
    fn end_call(&mut self, id: &str) -> bool {
        let Some(open) = self.pending_calls.get_mut(id) else {
            return false;
        };
        *open -= 1;
        if *open == 0 {
            self.pending_calls.remove(id);
        }
        true
    }

    fn ask(&mut self, causes: &[&str], ctx: &mut Ctx) {
        self.ask_with(causes, None, ctx);
    }

    /// `reminder` is the last message of this one request. It is not material,
    /// so no later request repeats it.
    fn ask_with(&mut self, causes: &[&str], reminder: Option<&str>, ctx: &mut Ctx) {
        let mut input = match self.material_input().or_else(|error| {
            eprintln!("slow recovery for live material: {error}");
            self.repair_material_pages(ctx.log())?;
            self.material_input()
        }) {
            Ok(input) => input,
            Err(error) => {
                let affected: Vec<String> = causes.iter().map(|id| (*id).to_string()).collect();
                ctx.fail("read conversation material", error.to_string(), &affected);
                return;
            }
        };
        if let (Some(text), Some(parts)) = (reminder, input["parts"].as_array_mut()) {
            parts.push(json!({"inline": {"role": "user", "content": text}}));
            let fingerprint = super::model_common::material_fingerprint(parts);
            input["fingerprint"] = json!(fingerprint);
        }
        let new_inputs = std::mem::take(&mut self.unseen_inputs);
        let mut causes = causes.to_vec();
        for id in &new_inputs {
            if !self.work_inputs.contains(id) {
                self.work_inputs.push(id.clone());
            }
            if !causes.contains(&id.as_str()) {
                causes.push(id.as_str());
            }
        }
        // The offered tools are whatever the assembled providers declare
        // (collected by the kernel, provider-stamped, refreshed on hot
        // install) plus any hand-written extras from this loop's config
        let mut tools = ctx.tool_decls();
        tools.extend(self.tools.iter().cloned());
        let mut request = json!({
            "model": self.model,
            "input": input,
            "workInputs": self.work_inputs,
        });
        self.finish.offer(tools, &mut request);
        self.awaiting_model = Some(model_outcome::PendingModel::new(
            ctx.source(),
            ctx.log().snapshot_end(),
            &causes,
        ));
        ctx.emit(
            "ask",
            EventDraft::new(ce::MODEL_CALL_STARTED, &causes, request),
        );
    }

    /// The reply is the data channel; the turn event is a pure boundary. Both
    /// are caused by `causes` — sibling causes, since an emission cannot know
    /// the id its sibling will receive at append time.
    fn end_turn(&mut self, causes: &[&str], reply: Value, ctx: &mut Ctx) {
        ctx.emit("out", EventDraft::new(ce::OUTPUT_REPLY, causes, reply));
        ctx.emit(
            "out",
            EventDraft::new(ce::TURN_COMPLETED, causes, json!({})),
        );
        self.work_inputs.clear();
        self.finish.reset();
    }

    /// Something arrived while the turn was ending. The reply belongs to what
    /// was asked before it; this asks again so the newcomer is answered too,
    /// rather than lying in the material unread until someone types again.
    fn ask_about_unseen_inputs(&mut self, cause: &str, ctx: &mut Ctx) {
        if !self.unseen_inputs.is_empty() {
            self.ask(&[cause], ctx);
        }
    }

    /// Whether a finish tool succeeded in the round that just closed; if so,
    /// the turn has ended.
    fn finish_round(&mut self, ctx: &mut Ctx) -> bool {
        let Some(done) = self.finish.take_finished() else {
            return false;
        };
        self.gathered.clear();
        let reply = json!({"text": Value::Null, "error": Value::Null, "cancelled": false,
                           "finishedBy": done.by});
        self.end_turn(&[&done.result, &done.answer], reply, ctx);
        self.ask_about_unseen_inputs(&done.result, ctx);
        true
    }
}

/// What to ask for when the model makes this call.
///
/// A dispatcher call carries a DEFERRED tool inside: unwrap mechanically (same
/// call id, no policy) so routing, gates and results all see a normal call.
///
/// The ledger refuses a request without the name of a tool, or with a number or
/// a boolean for arguments, and one that is not recorded never ends: the round
/// would wait forever. So a dispatcher call that does not say what to run is
/// not unwrapped. Nobody provides the dispatcher, and the model hears how to
/// call it. Any other tool gets such arguments as text, and says itself what it
/// needs.
fn request_for(call: &Value) -> Value {
    let is_scalar = |arguments: &Value| arguments.is_number() || arguments.is_boolean();
    let mut asked = (&call["tool"], &call["arguments"]);
    // Now and then a model wraps a call twice
    while asked.0 == DEFERRED_DISPATCHER {
        let inside = (&asked.1["tool"], &asked.1["arguments"]);
        let is_named = inside
            .0
            .as_str()
            .is_some_and(|name| !name.trim().is_empty());
        if !is_named || is_scalar(inside.1) {
            break;
        }
        asked = inside;
    }
    let (tool, arguments) = asked;
    let arguments = match is_scalar(arguments) {
        true => json!(arguments.to_string()),
        false => arguments.clone(),
    };
    json!({"call": call["id"], "tool": tool, "arguments": arguments})
}

impl Component for AgentLoop {
    fn restore(&mut self, ctx: &mut Ctx) {
        if let Some(problem) = self.finish.invalid() {
            let problem = problem.to_string();
            ctx.fail("read loop configuration", problem, &[]);
            return;
        }
        if let Err(error) = self.finish.restore(ctx.log(), ctx.source()) {
            ctx.fail("restore the open turn", error.to_string(), &[]);
        }
    }

    fn handle(&mut self, port: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        match super::call_purpose::auxiliary(ctx.log(), event) {
            Ok(true) => return,
            Ok(false) => {}
            Err(error) => {
                ctx.fail("classify conversation outcome", error.to_string(), &[]);
                return;
            }
        }
        let ended = if port == "faults" {
            match event
                .causes
                .iter()
                .map(|cause| ctx.log().get(cause))
                .collect::<std::io::Result<Vec<_>>>()
            {
                Ok(events) => events.into_iter().flatten().collect::<Vec<_>>(),
                Err(error) => {
                    ctx.fail("resolve interrupted calls", error.to_string(), &[]);
                    return;
                }
            }
        } else {
            Vec::new()
        };
        let model_ended = if matches!(port, "model" | "faults") {
            match self.settle_model(event, ctx.log()) {
                Ok(ended) => ended,
                Err(error) => {
                    ctx.fail("correlate model outcome", error.to_string(), &[]);
                    return;
                }
            }
        } else {
            false
        };
        // Keep late records in the ledger, not in live material or execution.
        // A mixed interruption can still settle tools even if its model target
        // is stale. Extra non-request causes do not make it a tool outcome.
        if (port == "model" && !model_ended)
            || (port == "faults"
                && !model_ended
                && ended
                    .iter()
                    .any(|request| request.event_type == ce::MODEL_CALL_STARTED)
                && !ended
                    .iter()
                    .any(|request| request.event_type == ce::TOOL_EXEC_STARTED))
        {
            return;
        }
        if let Err(error) = self.accept_material(ctx.log(), event, ctx.source()) {
            ctx.fail("restore conversation material", error.to_string(), &[]);
            return;
        }
        match port {
            // Word for the model, which starts nothing. It is in the material
            // now, so the next question carries it, whoever asks that one.
            "input" if event.event_type == ce::WAKE && event.payload["quiet"] == true => {}
            // MID-TURN INSERTION. A line typed while the turn runs, or a
            // background wake, is not a new turn and must not become a second
            // question on top of an unanswered one — that is the shape both
            // wire formats reject outright. It is already in `parts`, so the
            // NEXT question this loop asks carries it, which is the earliest
            // moment it could be heard. Until then it is merely unseen.
            "input" if self.awaiting_model.is_some() || self.round_open() => {
                self.unseen_inputs.push(event.id.clone());
            }
            "input" => {
                self.work_inputs.clear();
                self.unseen_inputs.push(event.id.clone());
                self.ask(&[&event.id], ctx);
            }
            "model" => {
                // Calls make up a round, which is over when each of them has ended
                match event.payload["toolCalls"].as_array() {
                    Some(calls) if !calls.is_empty() => {
                        self.pending_calls.clear();
                        self.pending_unnamed = 0;
                        for call in calls {
                            match call["id"].as_str() {
                                Some(id) => {
                                    *self.pending_calls.entry(id.to_string()).or_default() += 1;
                                }
                                None => self.pending_unnamed += 1,
                            }
                        }
                        self.gathered.clear();
                        self.only_wait_receipts = true;
                        self.finish.round_started(&event.id);
                        let mut references =
                            crate::background_aliases::operations::Resolver::default();
                        for call in calls {
                            let mut request = request_for(call);
                            references.normalize(ctx.log(), &mut request);
                            ctx.emit(
                                "run",
                                EventDraft::new(ce::TOOL_EXEC_STARTED, &[&event.id], request),
                            );
                        }
                    }
                    _ => {
                        let mut reply = json!({
                            "text": event.payload["text"],
                            "error": event.payload["error"],
                            "cancelled": event.payload["status"] == "cancelled",
                        });
                        match self.finish.judge(&event.payload) {
                            finish::Answer::Final => {}
                            finish::Answer::Remind(text) => {
                                self.ask_with(&[&event.id], Some(&text), ctx);
                                return;
                            }
                            finish::Answer::Unfinished => finish::mark_unfinished(&mut reply),
                        }
                        self.end_turn(&[&event.id], reply, ctx);
                        self.ask_about_unseen_inputs(&event.id, ctx);
                    }
                }
            }
            "faults" => {
                // The chain is closed, just not by a result. Stop waiting on
                // it; the model learns what happened from the material, where
                // the adapters render it as an outcome nobody knows.
                // A MODEL call ending is the end of the round, not of one
                // errand inside it: no answer is coming, so waiting for one
                // is waiting forever. Say so outwardly and close the turn —
                // silence here is a session that looks busy with nothing on
                // its way back. Deliberately no re-ask: the usual reason the
                // adapter did not answer is that it is gone, and asking again
                // would be a loop with no way out of it.
                if model_ended {
                    self.pending_calls.clear();
                    self.pending_unnamed = 0;
                    self.gathered.clear();
                    let reply = json!({"text": Value::Null, "error": Value::Null,
                                       "cancelled": true});
                    self.end_turn(&[&event.id], reply, ctx);
                    return;
                }
                let closed: Vec<Option<String>> = ended
                    .iter()
                    .filter(|started| started.event_type == ce::TOOL_EXEC_STARTED)
                    .map(|started| started.payload["call"].as_str().map(str::to_string))
                    .collect();
                let mut freed = false;
                for call in closed {
                    match call {
                        Some(call) => freed |= self.end_call(&call),
                        // A call with no id of its own is only counted, so its
                        // settlement can only be counted too
                        None if self.pending_unnamed > 0 => {
                            self.pending_unnamed -= 1;
                            freed = true;
                        }
                        None => {}
                    }
                }
                if freed && !self.round_open() {
                    if self.finish_round(ctx) {
                        return;
                    }
                    let gathered = std::mem::take(&mut self.gathered);
                    let mut causes: Vec<&str> = gathered.iter().map(String::as_str).collect();
                    causes.push(&event.id);
                    self.ask(&causes, ctx);
                }
            }
            "tools" => {
                // Only a result for a call this round is WAITING on counts. A
                // duplicate, or one arriving after the round closed, is not
                // progress — and must not be mistaken for the round finishing.
                let answered = event.payload["call"].as_str().unwrap_or_default();
                if !self.end_call(answered) {
                    if self.pending_unnamed == 0 {
                        return; // a duplicate, or one arriving after the round closed
                    }
                    self.pending_unnamed -= 1;
                }
                self.only_wait_receipts &=
                    event.payload["status"] == "ok" && event.payload["continuation"] == "wait";
                self.gathered.push(event.id.clone());
                if let Err(error) = self.finish.observe_result(ctx.log(), event) {
                    ctx.fail("read the finished tool call", error.to_string(), &[]);
                    return;
                }
                if !self.round_open() {
                    if self.finish_round(ctx) {
                        return;
                    }
                    let gathered = std::mem::take(&mut self.gathered);
                    let causes: Vec<&str> = gathered.iter().map(String::as_str).collect();
                    // A wake can beat its receipt to this component. Likewise,
                    // a person may have spoken while the tools were running.
                    // Never park on top of input the model has not seen.
                    if self.only_wait_receipts && self.unseen_inputs.is_empty() {
                        self.work_inputs.clear();
                        ctx.emit("state", EventDraft::new(WAITING, &causes, json!({}))
                            .with_reason("Only waiting receipts arrived; yield until new input instead of polling"));
                    } else {
                        self.ask(&causes, ctx);
                    }
                }
            }
            _ => {}
        }
    }
}
