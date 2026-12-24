//! Subagent — handing a piece of work to a second agent and getting one answer
//! back.
//!
//! This is NOT the scheduling layer the backlog is waiting on, and it is
//! deliberately not named after it. There is no scheduling here: no queue, no
//! priority, no task graph, no arbitration between agents competing for
//! anything. One request opens one stream, immediately. What it did prove is
//! the standing promise that layer will be held to — it connected without
//! changing one line of the four contracts or the envelope.
//!
//! One tool, `AskExpert`, hands the work over. Its description lists who there
//! is, so the first call can name somebody. It was called `ask` before, and
//! ledgers from that time have to be read as well as new ones.
//!
//! An expert is nothing exotic: a set of tools and a prompt. Which tools it has
//! is not a promise it makes, it is the assembly of the stream it runs in —
//! an expert that reads has no writing component in it at all.
//!
//! Handing work over is shaped exactly like `Run`: foreground waits for the
//! answer, unless the person moves it to the background meanwhile; background
//! comes back with a number and wakes you later. The two
//! differ in who writes the call's outcome, because the work does not happen
//! here:
//!
//! - **background** — this component writes the outcome now (a job number),
//!   and the host writes a wake when the answer arrives.
//! - **foreground** — this component writes NOTHING, and the host writes the
//!   outcome when the answer arrives. Until then the call is simply open, the
//!   ordinary state of any tool that takes a while.
//!
//! That difference decides what `restore` has to say. The call of a background
//! job was answered long ago, so a reopen has to say separately that the job
//! died: nobody else will. A foreground call is still open on the ledger, and
//! the kernel already has a rule for open calls at reopen: it writes
//! `interrupted`. That is the ending. It cannot say what an expert may have done
//! by then, or where that is written down, so this component adds a note, which
//! ends nothing and starts no turn.

use serde_json::{json, Map, Value};

use super::branch::Branch;
use crate::contracts::component::{ComponentManifest, EffectSurface, PortDecl, RuntimeKind};
use crate::contracts::core_events as ce;
use crate::contracts::event::{EventDraft, EventEnvelope, EventTypeDecl};
use crate::kernel::host::{Component, Ctx};

pub const NAME: &str = "subagent";

/// This component's own letterhead. "Expert" and "job" are ITS words and they
/// stay on its letters — the core never learns them, exactly as it never
/// learned "session".
pub const STREAM_REQUESTED: &str = "subagent.stream.requested";

pub const ASK: &str = "AskExpert";
/// What the tool was called before, in ledgers. Nothing answers to it any more.
const FORMERLY: &str = "ask";
pub const CANCEL: &str = "CancelExpert";
pub const CANCEL_REQUESTED: &str = "subagent.stream.cancel_requested";

/// An expert has begun, in the stream and with the ledger named in it. Until
/// then it waits for others to be done. Written by the host.
pub const STREAM_BEGAN: &str = "subagent.stream.began";
/// The person moved a call that waited for an expert to the background. The
/// receipt that ends the call is an event of its own. Written by the host.
pub const STREAM_MOVED: &str = "subagent.stream.moved";

/// An expert wants to run a command, and the gate of this stream has to say
/// whether it may. Written by the host, for the expert named in it. The call
/// that sent the expert is the cause, and the origin is the question in the
/// expert's own stream.
pub const PERMISSION_REQUESTED: &str = "subagent.permission_requested";
/// The expert is over, and so are its questions that have no answer yet.
pub const PERMISSION_WITHDRAWN: &str = "subagent.permission_withdrawn";
/// The output port of both. An assembly that leads it to no gate lets nobody
/// answer, and its experts are refused every command they would have to ask for.
pub const PERMISSION_PORT: &str = "permission";

/// Whether this result of [`ASK`] only says that the expert went on in the
/// background. Receipts in older ledgers have nothing but the job.
pub fn is_receipt(result: &Value) -> bool {
    let only_job = |result: &Map<String, Value>| result.len() == 1 && result.contains_key("job");
    result["background"] == true || result.as_object().is_some_and(only_job)
}

/// Whether a call to this tool sends an expert, or did when it was recorded.
pub fn sends_an_expert(tool: &str) -> bool {
    [ASK, FORMERLY].contains(&tool)
}

/// One line for each expert, as the model is shown them.
fn listed(roster: &[Value]) -> String {
    let line = |expert: &Value| {
        // The text of somebody's definition is not to look like another entry.
        let field = |key: &str| {
            let words: Vec<_> = expert[key].as_str()?.split_whitespace().collect();
            let mut text = words.join(" ");
            if let Some((cut, _)) = text.char_indices().nth(LONGEST) {
                text.truncate(cut);
                text.push('…');
            }
            (!text.is_empty()).then_some(text)
        };
        let name = field("name").unwrap_or_default();
        match field("description") {
            Some(description) => format!("\n- {name}: {description}"),
            None => format!("\n- {name}"),
        }
    };
    roster.iter().map(line).collect()
}

/// The most that the list says about one expert.
const LONGEST: usize = 400;

/// The models that an expert can be sent with: those of the catalog whose key
/// is there. By name, in the order of the catalog.
pub fn models() -> Vec<String> {
    let usable = crate::models::usable().into_iter();
    usable.map(|entry| entry.id).collect()
}

/// `roster` is who can be named: an object with `name` and `description` each.
/// `models` are the names to choose from, if there is a choice.
pub fn tool_decls(roster: &[Value], models: &[String]) -> Vec<Value> {
    let who = match roster {
        [] => String::new(),
        _ => format!("\n\nThe experts:{}", listed(roster)),
    };
    let mut decls = vec![
        json!({
            "name": ASK,
            "description": format!("Hand work to an expert: a second agent with its own fresh \
                context and its own tools. It CANNOT see this conversation, so `prompt` must stand \
                on its own: what to do, where to look, what to report back. You wait for the \
                answer, and several experts that you send in one go work at the same time. With \
                background=true you go on with something else, and the answer reaches you later \
                as a wake. Four work at once, and more wait for their \
                turn. After 30 minutes, or 50 rounds of tool calls, an expert has to answer with \
                what it has, so do not make one errand of too much. Hand over work whose PROCESS you do not \
                need to see — a wide search, reading many files to settle one question. Do not \
                hand over work where watching each step is the point, such as editing code.{who}"),
            "parameters": {
                "type": "object",
                "properties": {
                    "expert": {"type": "string", "description": "Its name, from the list"},
                    "prompt": {"type": "string"},
                    "background": {"type": "boolean", "description": "Default false"},
                },
                "required": ["expert", "prompt"],
            },
            // An expert reaches wherever its own assembly reaches, and this
            // declaration is shared by all of them. Declaring anything narrower
            // would show a policy gate a harmless-looking errand; what actually
            // bounds one expert is the set of components in its stream.
            "effects": {
                "reads": ["*"],
                "writes": ["*"],
                "network": ["*"],
                "executes": true,
            },
            // Either way, decided per call — the same as `Run`
            "async": "optional",
        }),
        json!({
            "name": CANCEL,
            "description": "Request cancellation of an expert job delegated by this stream. Requires its exact short reference in this stream or its legacy job number, and a reason. Acceptance is not completion: the expert reports its final disposition separately. Already performed actions are not rolled back; uncooperative in-process work may have an unknown outcome.",
            "parameters": {
                "type": "object",
                "properties": {
                    "job": {"oneOf":[{"type":"integer","minimum":1},{"type":"string","pattern":"^[0-9a-f]{8,64}$"}]},
                    "reason": {"type": "string", "minLength": 1}
                },
                "required": ["job", "reason"],
                "additionalProperties": false
            },
            "effects": {"reads": [], "writes": ["expert jobs in this stream"], "network": [], "executes": false, "reversible": false}
        }),
    ];
    if !models.is_empty() {
        let text = format!(
            "Leave it out: the expert then has the model that you have. Name another only if the \
             person asks for it, or if the errand clearly suits it. Not for experts that the \
             user defined, which have their own. One of: {}",
            models.join(", ")
        );
        decls[0]["parameters"]["properties"]["model"] =
            json!({"type": "string", "description": text});
    }
    decls
}

pub fn manifest() -> ComponentManifest {
    ComponentManifest {
        name: NAME.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        runtime: RuntimeKind::Inproc,
        entry: format!("builtin:{NAME}"),
        inputs: vec![PortDecl::new("execute", &[ce::TOOL_EXEC_STARTED])],
        outputs: vec![
            // Written here for a refusal and for a background hand-off;
            // written by the HOST for a foreground one.
            PortDecl::new("outcome", &[ce::TOOL_EXEC_COMPLETED]),
            // Read by whoever owns the StreamHost — no wire carries it
            PortDecl::new("request", &[STREAM_REQUESTED, CANCEL_REQUESTED]),
            // Written by the host, for whoever reads the ledger
            PortDecl::new("state", &[STREAM_BEGAN, STREAM_MOVED]),
            // Written by the host, for the gate that judges this stream's own
            // commands
            PortDecl::new(
                PERMISSION_PORT,
                &[PERMISSION_REQUESTED, PERMISSION_WITHDRAWN],
            ),
            // A background answer arrives the way a finished command's does
            PortDecl::new("wake", &[ce::WAKE]),
        ],
        events: vec![
            EventTypeDecl::new(
                STREAM_REQUESTED,
                "A stream is wanted so an expert can do this work",
            )
            .with_schema(json!({
                "type": "object",
                "required": ["job", "expert", "prompt", "background", "call"],
                "properties": {
                    "job": {"type": "integer"},
                    "expert": {"type": "string"},
                    "prompt": {"type": "string"},
                    "background": {"type": "boolean"},
                    "call": {},
                    "execution": {"type": "object"},
                    // Only when the call asked for one
                    "model": {"type": "string"},
                },
            })),
            EventTypeDecl::decision(
                CANCEL_REQUESTED,
                "The parent requests cancellation of its own expert job",
            )
            .with_schema(json!({
                "type": "object",
                "required": ["job", "call", "reason"],
                "properties": {
                    "job": {"type": "integer", "minimum": 1},
                    "call": {},
                    "reason": {"type": "string", "minLength": 1}
                }
            })),
            EventTypeDecl::new(STREAM_BEGAN, "An expert has begun").with_schema(json!({
                "type": "object",
                "required": ["job", "stream", "ledger"],
                "properties": {
                    "job": {"type": "integer", "minimum": 1},
                    "stream": {"type": "string"},
                    "ledger": {"type": ["string", "null"]}
                }
            })),
            EventTypeDecl::new(STREAM_MOVED, "Nobody waits for this expert any more").with_schema(
                json!({
                    "type": "object",
                    "required": ["job"],
                    "properties": {"job": {"type": "integer", "minimum": 1}}
                }),
            ),
            EventTypeDecl::new(
                PERMISSION_REQUESTED,
                "An expert asks whether it may run a command",
            )
            .with_schema(json!({
                "type": "object",
                "required": ["job", "expert", "background", "call", "tool", "arguments"],
                "properties": {
                    "job": {"type": "integer", "minimum": 1},
                    "expert": {"type": "string"},
                    "background": {"type": "boolean"},
                    // The call that sent the expert, not the one it wants to make
                    "call": {},
                    "tool": {"type": "string"},
                    "arguments": {}
                }
            })),
            EventTypeDecl::new(
                PERMISSION_WITHDRAWN,
                "The questions of an expert that is over need no answer",
            )
            .with_schema(json!({
                "type": "object",
                "required": ["job"],
                "properties": {"job": {"type": "integer", "minimum": 1}}
            })),
        ],
        default_wiring: Vec::new(),
        capabilities: Some(EffectSurface {
            reads: vec!["*".to_string()],
            writes: vec!["*".to_string()],
            network: vec!["*".to_string()],
            executes: true,
            ..Default::default()
        }),
        implements: vec!["tool-provider".to_string()],
        tools: tool_decls(&[], &[]),
        prompt: Some(
            "An expert starts with a blank context and cannot read this conversation, so \
             everything it needs has to be in the prompt you hand it. An expert cannot ask \
             for another expert."
                .to_string(),
        ),
        handle_timeout_ms: None,
        ..Default::default()
    }
}

/// The experts that come with the assembly. From the instance config, because
/// who exists is the assembler's knowledge: the host is what registers a stream
/// template per expert, so the host is what knows which names will open.
fn experts(config: Option<&Value>) -> Vec<Value> {
    config
        .and_then(|c| c.get("experts"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// Everybody whom an instance with this config can send now: those of the
/// assembly, and those that the user has defined and activated. What is wrong
/// with the latter is said when one of them is asked for.
pub fn roster(config: Option<&Value>) -> Vec<Value> {
    let catalog = catalog(config).and_then(Result::ok);
    everybody(&experts(config), catalog.as_ref())
}

fn everybody(own: &[Value], catalog: Option<&Catalog>) -> Vec<Value> {
    let mut roster = own.to_vec();
    let Some(catalog) = catalog else {
        return roster;
    };
    // A short name that the user has given as well, activated or not, is
    // refused as ambiguous, and every name in the list has to work.
    // So is every short name while the user's own cannot all be read.
    let theirs = catalog.names();
    let shared = |name: &str| match &theirs {
        Ok(theirs) => theirs.iter().any(|it| it.split(':').nth(1) == Some(name)),
        Err(_) => true,
    };
    for expert in &mut roster {
        if let Some(name) = expert["name"].as_str().filter(|name| shared(name)) {
            expert["name"] = json!(format!("builtin:{name}"));
        }
    }
    roster.extend(catalog.activated());
    roster
}

type Catalog = crate::experts::catalog::Catalog;

fn catalog(config: Option<&Value>) -> Option<Result<Catalog, String>> {
    let definitions = config?
        .get("definitions")
        .filter(|value| !value.is_null())?;
    let parsed = serde_json::from_value(definitions.clone());
    let parsed = parsed.map_err(|error: serde_json::Error| error.to_string());
    Some(parsed.and_then(Catalog::new))
}

pub struct Subagent {
    next_job: u64,
    /// How deep this stream already is. An expert's own stream is configured
    /// `depth: 1`, and at that depth handing work on is refused. One sentence
    /// could otherwise open a tree, while neither the bill nor the panel that
    /// stops things is ready to catch one.
    depth: u64,
    roster: Vec<Value>,
    catalog: Option<Result<Catalog, String>>,
    /// The models named in the description. Others are looked up.
    models: Vec<String>,
    exclusive: bool,
}

impl Subagent {
    pub fn from_config(config: Option<&Value>) -> Self {
        Self {
            next_job: 1,
            depth: config
                .and_then(|c| c.get("depth"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
            roster: experts(config),
            catalog: catalog(config),
            models: config
                .and_then(|c| serde_json::from_value(c.get("models")?.clone()).ok())
                .unwrap_or_default(),
            exclusive: config
                .and_then(|c| c.get("exclusive"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }

    fn knows(&self, name: &str) -> bool {
        self.roster.iter().any(|e| e["name"].as_str() == Some(name))
    }

    /// The answer to a name that nobody has. The one place where the list comes
    /// back from a call, for a model that has it wrong or an old one.
    fn nobody(&self, name: &str) -> Value {
        let catalog = self.catalog.as_ref().and_then(|it| it.as_ref().ok());
        let roster = everybody(&self.roster, catalog);
        let problem = match name {
            "" => "`expert` has to name the expert to send.".to_string(),
            _ => format!("There is no expert named {name}."),
        };
        let message = format!("{problem} These can be sent:{}", listed(&roster));
        refusal("ask.unknown_expert", &message)
    }

    /// Decide what this call produces. Emits nothing, so the caller controls
    /// what lands and in which order.
    ///
    /// `None` for the outcome means this call is answered by the host later —
    /// the foreground hand-off, and the only path that leaves the call open.
    fn decide_with_catalog(
        &mut self,
        args: &Value,
        call: &Value,
        reader: &crate::LogReader,
    ) -> (Option<Value>, Option<Value>) {
        if self.catalog.is_none()
            || self.depth > 0
            || args["expert"].as_str().is_none_or(str::is_empty)
            || args["prompt"]
                .as_str()
                .is_none_or(|prompt| prompt.trim().is_empty())
        {
            return self.decide(args, call);
        }
        let requested = args["expert"].as_str().unwrap_or("").to_owned();
        if let Some(builtin) = requested.strip_prefix("builtin:") {
            let mut args = args.clone();
            args["expert"] = json!(builtin);
            return self.decide(&args, call);
        }
        let catalog = match self.catalog.as_ref().expect("catalog presence checked") {
            Ok(catalog) => catalog,
            Err(error) => return (Some(refusal("expert.unavailable", error)), None),
        };
        let prepared = (|| -> Result<Option<(Value, Option<Value>)>, String> {
            let builtin = self.knows(&requested);
            let Some(name) = catalog.qualify(&requested, builtin)? else {
                return Ok(None);
            };
            let mut args = args.clone();
            if let Some(builtin) = name.strip_prefix("builtin:") {
                args["expert"] = json!(builtin);
                Ok(Some((args, None)))
            } else {
                let execution = catalog.resolve(&name, Some(reader))?;
                args["expert"] = json!(name);
                let execution = serde_json::to_value(execution);
                let execution = execution.map_err(|error| error.to_string())?;
                Ok(Some((args, Some(execution))))
            }
        })();
        match prepared {
            Ok(Some((args, execution))) => self.decide_prepared(&args, call, execution),
            Ok(None) => (Some(self.nobody(&requested)), None),
            Err(error) => (Some(refusal("expert.unavailable", &error)), None),
        }
    }

    fn decide(&mut self, args: &Value, call: &Value) -> (Option<Value>, Option<Value>) {
        self.decide_prepared(args, call, None)
    }

    fn decide_prepared(
        &mut self,
        args: &Value,
        call: &Value,
        execution: Option<Value>,
    ) -> (Option<Value>, Option<Value>) {
        let prompt = args["prompt"].as_str().unwrap_or("").trim();
        if prompt.is_empty() {
            return (
                Some(refusal(
                    "ask.no_prompt",
                    "an expert starts with a blank context, so `prompt` cannot be empty",
                )),
                None,
            );
        }
        if self.depth > 0 {
            return (
                Some(refusal(
                    "ask.too_deep",
                    "an expert cannot ask for another expert; do this work yourself",
                )),
                None,
            );
        }
        let expert = args["expert"].as_str().unwrap_or("");
        if execution.is_none() && !self.knows(expert) {
            return (Some(self.nobody(expert)), None);
        }
        let model = args["model"].as_str().filter(|model| !model.is_empty());
        if let Some(model) = model {
            if execution.is_some() {
                let message = format!(
                    "{expert} has a model of its own, which the user chose. Leave out `model`."
                );
                return (Some(refusal("ask.own_model", &message)), None);
            }
            // The host reads the catalog for one that is in the description. Here
            // it is only read for another name: it may be new.
            let known = self.models.iter().any(|it| it == model);
            let models = if known { Vec::new() } else { models() };
            if !known && !models.iter().any(|it| it == model) {
                let message = match models.as_slice() {
                    [] => "No other model is configured. Leave out `model`.".to_string(),
                    _ => format!(
                        "There is no model named {model} with a key. There are: {}. Without \
                         `model` the expert has the model that you have.",
                        models.join(", ")
                    ),
                };
                return (Some(refusal("ask.unknown_model", &message)), None);
            }
        }
        // The person can still move it to the background while it is waited for.
        let background = args["background"] == true;
        let job = self.next_job;
        self.next_job += 1;
        let mut wanted = json!({
            "job": job,
            "expert": expert,
            "prompt": prompt,
            "background": background,
            "call": call,
        });
        if let Some(execution) = execution {
            wanted["execution"] = execution;
        }
        if let Some(model) = model {
            wanted["model"] = json!(model);
        }
        let outcome =
            background.then(|| json!({"status": "ok", "result": {"job": job, "background": true}}));
        (outcome, Some(wanted))
    }
}

/// The request that this one is a copy of, as the loop made it. Gates pass it on
/// as copies, each with the one before as its cause.
fn first_copy(log: &crate::LogReader, started: &str) -> std::io::Result<String> {
    let mut first = started.to_string();
    while let Some(copy) = log.get(&first)? {
        let mut before = None;
        for cause in &copy.causes {
            let cause = log.get(cause)?;
            let same = cause.filter(|cause| {
                cause.event_type == ce::TOOL_EXEC_STARTED
                    && cause.payload["call"] == copy.payload["call"]
            });
            before = before.or(same.map(|cause| cause.id));
        }
        match before {
            Some(before) => first = before,
            None => break,
        }
    }
    Ok(first)
}

fn refusal(code: &str, message: &str) -> Value {
    json!({"status": "error", "error": {
        "code": code,
        "message": message,
        "blame": "request",
        "retryable": false,
        "transient": false,
    }})
}

impl Component for Subagent {
    /// Settle BACKGROUND jobs that never reported back. For one that was waited
    /// for, the kernel has ended the call by now, and only the note about its
    /// record is left to add.
    ///
    /// `ctx.emit`, not the injector: this costs no model call and rides out
    /// with the next turn, the same bargain background commands strike.
    fn restore(&mut self, ctx: &mut Ctx) {
        let mut last_job = 0u64;
        let mut requests = Vec::new();
        let mut ended = std::collections::HashSet::new();
        let mut moved = std::collections::HashSet::new();
        let mut began = std::collections::HashMap::new();
        // The calls that the kernel has just ended because of the restart, and
        // how many times the stream was opened after what is being read
        let mut cut_off = std::collections::HashSet::new();
        let mut opened = 0;
        // Keep identities, never the full text of every historical reply.
        if let Err(error) = ctx.log().scan_back_types(
            &[
                STREAM_REQUESTED,
                STREAM_BEGAN,
                ce::INTERRUPTED,
                ce::STREAM_RESUMED,
                STREAM_MOVED,
                ce::WAKE,
            ],
            |event, _| {
                if event.event_type == STREAM_REQUESTED {
                    if let Some(job) = event.payload["job"].as_u64() {
                        last_job = last_job.max(job);
                        let started = event.causes.first().cloned().unwrap_or_default();
                        let background =
                            event.payload["background"] == true || moved.contains(&job);
                        // One that was waited for matters only if this restart cut
                        // it off. Which it did is seen to below.
                        if background || opened == 1 && !cut_off.is_empty() {
                            requests.push((job, started, event.seq, background));
                        }
                    }
                } else if event.event_type == STREAM_BEGAN {
                    if let Some(job) = event.payload["job"].as_u64() {
                        began.insert(job, event.payload["ledger"].clone());
                    }
                } else if event.event_type == ce::INTERRUPTED {
                    let restart = event.source == "core" && event.payload["by"] == "restart";
                    if restart && opened == 0 {
                        cut_off.extend(event.causes.iter().cloned());
                    }
                } else if event.event_type == ce::STREAM_RESUMED {
                    opened += 1;
                } else if event.event_type == STREAM_MOVED {
                    moved.extend(event.payload["job"].as_u64());
                } else if let Some(job) = event.payload["body"]["job"].as_u64() {
                    ended.insert(job);
                }
                Ok(None::<()>)
            },
        ) {
            ctx.fail("restore expert jobs", error.to_string(), &[]);
            return;
        }
        let Some(next_job) = last_job.checked_add(1) else {
            ctx.fail("restore expert jobs", "job identifier space exhausted", &[]);
            return;
        };
        let branch = match Branch::of(ctx.log()) {
            Ok(branch) => branch,
            Err(error) => {
                ctx.fail("restore expert jobs", error.to_string(), &[]);
                return;
            }
        };
        self.next_job = next_job;
        // A wake ends a job even when it reports an interruption.
        for (job, started, seq, background) in requests.into_iter().rev() {
            if ended.contains(&job) {
                continue;
            }
            let ledger = began.get(&job);
            if !background {
                // The ending of the call says all there is to say of one that
                // had not begun. It names the first copy of the request.
                let ended = first_copy(ctx.log(), &started).is_ok_and(|it| cut_off.contains(&it));
                if ledger.is_none() || !ended {
                    continue;
                }
            }
            if branch.left(seq) {
                let body = json!({"job": job});
                let (source, what) = (format!("expert:{job}"), format!("Expert job {job}"));
                if let Some(note) = branch.note(&source, &what, body, &started) {
                    ctx.emit("wake", note);
                }
                continue;
            }
            // Its answer can be lost although it was done: it goes into this
            // ledger last of all.
            let note = match ledger {
                Some(_) => {
                    "It may have done some or all of its work. Its own ledger has what it did."
                }
                None => "It may not have begun: there is no record of that.",
            };
            let mut wake = json!({
                "source": format!("expert:{job}"),
                "summary": format!("job {job} was cut off by a restart"),
                "body": {
                    "job": job,
                    "interrupted": "restart",
                    "text": Value::Null,
                    "ledger": ledger,
                    "note": note,
                },
            });
            if !background {
                wake["quiet"] = json!(true);
            }
            ctx.emit("wake", EventDraft::new(ce::WAKE, &[&started], wake));
        }
    }

    fn handle(&mut self, _port: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        let tool = event.payload["tool"].as_str().unwrap_or("");
        if tool != ASK && tool != CANCEL && !self.exclusive {
            return; // fan-out convention: silence on foreign tools
        }
        let call = event.payload["call"].clone();
        if tool == CANCEL {
            use crate::background_aliases::operations;
            if let Some(message) = event.payload[operations::RESOLUTION_ERROR].as_str() {
                let mut payload = operations::failure(message);
                payload["call"] = call;
                ctx.emit(
                    "outcome",
                    EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[&event.id], payload),
                );
                return;
            }
            let args = &event.payload["arguments"];
            let job = args["job"].as_u64().filter(|job| *job > 0);
            let reason = args["reason"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let (Some(job), Some(reason)) = (job, reason) {
                let mut payload = json!({"job": job, "reason": reason, "call": call});
                if let Some(reference) = event.payload.get(operations::REFERENCE) {
                    payload[operations::REFERENCE] = reference.clone();
                }
                let mut draft = EventDraft::new(CANCEL_REQUESTED, &[&event.id], payload);
                draft.reason = Some(reason.to_string());
                ctx.emit("request", draft);
            } else {
                let mut payload = refusal(
                    "expert.invalid_cancel",
                    "a positive job number and nonempty reason are required",
                );
                payload["call"] = call;
                ctx.emit(
                    "outcome",
                    EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[&event.id], payload),
                );
            }
            return;
        }
        let (outcome, wanted) = if tool == ASK {
            self.decide_with_catalog(&event.payload["arguments"], &call, ctx.log())
        } else {
            (
                Some(refusal("tool.unknown", &format!("unknown tool: {tool}"))),
                None,
            )
        };
        // The outcome lands FIRST where there is one. The host acts on the
        // request below, and an expert that finished before the outcome was
        // written would answer a round still waiting to hear its call was
        // accepted.
        if let Some(mut payload) = outcome {
            payload["call"] = call;
            ctx.emit(
                "outcome",
                EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[&event.id], payload),
            );
        }
        if let Some(body) = wanted {
            ctx.emit(
                "request",
                EventDraft::new(STREAM_REQUESTED, &[&event.id], body),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_models_are_named_only_if_there_is_a_choice() {
        let model = |names: &[&str]| {
            let names: Vec<_> = names.iter().map(|name| name.to_string()).collect();
            tool_decls(&[], &names)[0]["parameters"]["properties"]["model"].clone()
        };
        assert_eq!(model(&[]), Value::Null);
        let text = model(&["small", "large"])["description"].to_string();
        assert!(text.contains("Leave it out"), "{text}");
        assert!(text.contains("One of: small, large"), "{text}");
    }

    #[test]
    fn an_expert_with_a_model_of_its_own_takes_no_other() {
        let mut subagent = Subagent::from_config(None);
        let args = json!({"expert":"project:reviewer","prompt":"review","model":"small"});
        let own = Some(json!({"model_id":"large"}));
        let (outcome, wanted) = subagent.decide_prepared(&args, &json!("call"), own);
        assert_eq!(outcome.unwrap()["error"]["code"], "ask.own_model");
        assert!(wanted.is_none());
    }
}
