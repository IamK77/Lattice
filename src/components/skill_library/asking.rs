//! `InstallSkill` where a person can be shown what is in a skill.
//!
//! It is fetched first, into a folder that nobody loads skills from. Then the
//! question shows all of it, and only a yes to that very question puts it in
//! its place. No permission covers this, because each skill is another one. What
//! was fetched lives as long as the question does: a no, an interruption or the
//! end of Lattice takes it away.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::{json, Value};

use crate::components::{interruption, trust_policy};
use crate::contracts::component::{ComponentManifest, PortDecl};
use crate::contracts::core_events as ce;
use crate::contracts::event::{EventDraft, EventEnvelope, EventTypeDecl};
use crate::kernel::host::Ctx;
use crate::skills::{self, Candidate, Origin, Place, Reach, Sought};

use super::{error, installer_manifest, SKILL_INSTALLED};

pub const AUTH_REQUESTED: &str = "skill.authorization_requested";
pub const DECISION: &str = "skill.authorization_decided";

/// What the question is, for whoever shows it.
pub const CONFIRMATION: &str = "skill-install";

/// So many can wait for an answer. Each of them holds a folder.
const OPEN: usize = 5;

/// Of each thing that the model says, in characters. The card has room for more
/// than this only if one pages through it.
const LONGEST: usize = 500;

/// The installer with what it needs to ask.
pub fn asking_manifest() -> ComponentManifest {
    let mut manifest = installer_manifest();
    manifest.inputs.extend([
        PortDecl::new("answer", &[ce::EXTERNAL_INPUT]),
        PortDecl::new("control", &[ce::INTERRUPTED]),
    ]);
    manifest.outputs.extend([
        PortDecl::new("request", &[AUTH_REQUESTED]),
        PortDecl::new("decision", &[DECISION]),
        PortDecl::new("interrupted", &[ce::INTERRUPTED]),
    ]);
    manifest.events.extend(declarations());
    let text = |about: &str| json!({"type": "string", "maxLength": LONGEST, "description": about});
    manifest.tools = vec![json!({
        "name": "InstallSkill",
        "description": "Install a skill for all projects of the user, from a folder on this \
            machine or the https:// address of a public Git repository. The user sees what is in \
            it and is asked each time. If the source has several skills, you get their folders: \
            call again with `path`. Do not install skills in another way.",
        "parameters": {
            "type": "object",
            "properties": {
                "source": text("a folder, or an address"),
                "path": text("the folder of the skill in the source"),
                "ref": text("a branch, a tag or a commit"),
                "reason": text("what the user needs it for, in a sentence"),
            },
            "required": ["source", "reason"],
        },
        // Nothing here that a gate asks about: this one asks by itself
        "effects": {"reads": ["*"], "writes": ["<skills>"], "network": ["*"]},
    })];
    manifest
}

fn declarations() -> [EventTypeDecl; 2] {
    let file = json!({
        "type": "object",
        "required": ["path", "bytes", "script"],
        "properties": {
            "path": {"type": "string"},
            "bytes": {"type": "integer"},
            "script": {"type": "boolean", "description": "it looks like one that can be run"},
        },
    });
    let question = json!({
        "type": "object",
        "required": ["request", "held", "tool", "confirmation", "summary", "name", "source",
            "instructions", "files", "folder"],
        "properties": {
            "name": {"type": "string"},
            "source": {"type": "string"},
            "path": {"type": "string"},
            "ref": {"type": "string"},
            "commit": {"type": "string"},
            "instructions": {"description": "all of its SKILL.md"},
            "files": {"type": "array", "items": file},
            "folder": {"type": "string", "description": "where the files are until the answer"},
            "leftOut": {"type": "string", "description": "what of the source did not come along"},
            "startedBy": {
                "type": "object",
                "description": "who may start it",
                "required": ["model", "person"],
                "properties": {"model": {"type": "boolean"}, "person": {"type": "boolean"}},
            },
            "unsupported": {"type": "array", "items": {"type": "string"}},
            "before": {
                "type": "array",
                "items": {"type": "string"},
                "description": "skills of this project that it comes before",
            },
            "reason": {"type": "string", "description": "in the words of the model"},
        },
    });
    let decided = json!({
        "type": "object",
        "required": ["held", "verdict"],
        "properties": {"verdict": {"enum": ["granted", "refused", "expired"]}},
    });
    [
        EventTypeDecl::new(AUTH_REQUESTED, "A skill was fetched and waits for a yes")
            .with_schema(question)
            .with_documents(&["instructions"]),
        EventTypeDecl::decision(DECISION, "What became of the question about a skill")
            .with_schema(decided),
    ]
}

/// A question that waits for its answer.
struct Open {
    request: EventEnvelope,
    candidate: Candidate,
}

#[derive(Default)]
pub(super) struct Asking {
    /// The folder that the tools for files keep to, if they do. A source on this
    /// machine has to be in it as well.
    root: Option<String>,
    /// By the call that is held back
    open: HashMap<String, Open>,
}

impl Asking {
    pub fn within(root: Option<String>) -> Self {
        Self {
            root,
            ..Self::default()
        }
    }

    /// Questions from before are not answered any more: what they were about
    /// went with the program that asked.
    pub fn restore(&self, ctx: &mut Ctx) -> std::io::Result<()> {
        let mut decided = HashSet::new();
        let mut left = Vec::new();
        let kinds = [AUTH_REQUESTED, DECISION];
        ctx.log().scan_back_types(&kinds, |event, _| {
            let held = event.payload["held"].as_str().unwrap_or_default();
            if event.source != ctx.source() {
                return Ok(None::<()>);
            }
            if event.event_type == DECISION {
                decided.insert(held.to_string());
            } else if !decided.contains(held) {
                left.push((event.id.clone(), held.to_string()));
            }
            Ok(None)
        })?;
        for (question, held) in left {
            if !ctx.log().has_outcome(&held)? {
                decide(&[&held, &question], &held, "expired", EXPIRED, ctx);
            }
        }
        Ok(())
    }

    /// Fetch it and ask. The call gets its answer later, unless there is
    /// nothing to ask about.
    pub fn begin(&mut self, call: &EventEnvelope, ctx: &mut Ctx) -> Result<(), String> {
        let has_ended = ctx.log().has_outcome(&call.id);
        if self.open.contains_key(&call.id) || has_ended.map_err(|e| e.to_string())? {
            return Ok(());
        }
        if interruption::covers(ctx.log(), call).map_err(|e| e.to_string())? {
            not_run(call, None, ctx);
            return Ok(());
        }
        match self.look(call, ctx) {
            Err(payload) => finish(call, None, payload, ctx),
            Ok(candidate) => {
                let question = question(call, &candidate);
                ctx.emit(
                    "request",
                    EventDraft::new(AUTH_REQUESTED, &[&call.id], question),
                );
                let request = call.clone();
                let open = Open { request, candidate };
                self.open.insert(call.id.clone(), open);
            }
        }
        Ok(())
    }

    /// The skill, or the answer to the call if there is nothing to ask about.
    fn look(&self, call: &EventEnvelope, ctx: &Ctx) -> Result<Candidate, Value> {
        let bad = |why: &str| error("skill.bad_request", why, "request");
        let arguments = &call.payload["arguments"];
        let text = |name: &str| match &arguments[name] {
            Value::Null => Ok(None),
            Value::String(text) if text.trim().is_empty() => Ok(None),
            Value::String(text) if text.chars().count() > LONGEST => Err(bad(&format!(
                "`{name}` has more than {LONGEST} characters. The user has to read it"
            ))),
            Value::String(text) => Ok(Some(text.as_str())),
            _ => Err(bad(&format!("`{name}` has to be text"))),
        };
        let source = text("source")?.ok_or_else(|| bad("InstallSkill requires a `source`"))?;
        text("reason")?.ok_or_else(|| bad("InstallSkill requires a `reason`, for the user"))?;
        let (path, reference) = (text("path")?, text("ref")?);
        let place = self.place_of(source).map_err(|why| bad(&why))?;
        let source = place.as_deref().unwrap_or(source);
        if self.open.len() >= OPEN {
            let why = "the user has not answered about the skills before this one. Wait for that";
            return Err(error("skill.too_many", why, "request"));
        }
        let library = Place::of_person().skills();
        std::fs::create_dir_all(&library).map_err(|problem| {
            let why = format!("cannot create {}: {problem}", library.display());
            error("skill.install_failed", &why, "environment")
        })?;
        let cancelled = || ctx.cancelled();
        let sought = skills::seek(&library, source, path, reference, Reach::Public, &cancelled);
        if ctx.cancelled() {
            return Err(json!({"status": "cancelled", "result": "Nothing was installed."}));
        }
        let candidate = match sought {
            Err(why) => return Err(error("skill.fetch_failed", &why, "environment")),
            Ok(Sought::Several { folders, more }) => {
                return Err(json!({"status": "ok", "result": {
                    "text": "Nothing was installed. The source has several skills. Call again \
                             with one of these folders as `path`.",
                    "folders": folders,
                    "more": more,
                }}))
            }
            Ok(Sought::One(candidate)) => *candidate,
        };
        // As it will be shown: an address can become longer than it was written,
        // and the folder may be one that the source chose
        let Origin { source, path, .. } = &candidate.origin;
        for shown in [Some(source), path.as_ref()].into_iter().flatten() {
            if shown.chars().count() > LONGEST {
                let why = "its address or its folder is too long to be shown to the user";
                return Err(error("skill.invalid", why, "request"));
            }
        }
        if library.join(&candidate.name).symlink_metadata().is_ok() {
            let why = format!(
                "the user has a skill {} already, and it was not touched. They can use `lattice \
                 skill update` or `lattice skill remove` in a terminal",
                candidate.name
            );
            return Err(error("skill.exists", &why, "request"));
        }
        Ok(candidate)
    }

    /// Where a source on this machine is, if the tools for files are kept to a
    /// folder. They begin there with a path that is not absolute, and so does this.
    fn place_of(&self, source: &str) -> Result<Option<String>, String> {
        let root = self.root.as_deref().filter(|_| !source.contains("://"));
        let Some(root) = root.map(Path::new) else {
            return Ok(None);
        };
        let place = root.join(source);
        let real = root.canonicalize().ok().zip(place.canonicalize().ok());
        match (real, place.to_str()) {
            (Some((root, real)), Some(place)) if real.starts_with(&root) => Ok(Some(place.into())),
            _ => Err(format!(
                "there is no such folder in {}, which you are kept to. The user can install one \
                 from elsewhere with `lattice skill add`",
                root.display()
            )),
        }
    }

    /// An answer of the person, if it is to one of these questions.
    pub fn answer(&mut self, answer: &EventEnvelope, ctx: &mut Ctx) -> Result<(), String> {
        if answer.payload["channel"] != trust_policy::AUTH_CHANNEL {
            return Ok(());
        }
        let Some(question) = answer.payload["request"].as_str() else {
            return Ok(());
        };
        let question = ctx.log().get(question).map_err(|e| e.to_string())?;
        let is_ours = |event: &EventEnvelope| {
            event.event_type == AUTH_REQUESTED && event.source == ctx.source()
        };
        let Some(question) = question.filter(is_ours) else {
            return Ok(());
        };
        let held = question.payload["held"].as_str().unwrap_or_default();
        let has_ended = ctx.log().has_outcome(held).map_err(|e| e.to_string())?;
        let Some(Open { request, candidate }) = self.open.remove(held) else {
            return Ok(());
        };
        if has_ended {
            return Ok(());
        }
        // The answer can have waited here while another skill was fetched
        let is_stopped = interruption::covers(ctx.log(), &request).map_err(|e| e.to_string())?;
        if is_stopped || ctx.cancelled() {
            not_run(&request, Some(answer), ctx);
            return Ok(());
        }
        let causes = [held, question.id.as_str(), answer.id.as_str()];
        if answer.payload["approve"] != true {
            decide(&causes, held, "refused", "The user did not agree", ctx);
            let why = "The user refused this skill. Do not ask for it again, and do not install \
                       it in another way.";
            let payload = error("skill.refused", why, "request");
            finish(&request, Some(answer), payload, ctx);
            return Ok(());
        }
        decide(&causes, held, "granted", "The user agreed", ctx);
        let (name, origin) = (candidate.name.clone(), candidate.origin.clone());
        let is_for_model = candidate.starts.model;
        if let Err(why) = skills::install(&Place::of_person(), candidate) {
            let payload = error("skill.install_failed", &why, "environment");
            finish(&request, Some(answer), payload, ctx);
            return Ok(());
        }
        let mut record = json!({"name": name, "source": origin.source});
        with(&mut record, "path", &origin.path);
        with(&mut record, "ref", &origin.reference);
        with(&mut record, "commit", &origin.commit);
        let reason = request.payload["arguments"]["reason"].as_str();
        ctx.emit(
            "audit",
            EventDraft::new(SKILL_INSTALLED, &[held, &answer.id], record)
                .with_reason(reason.unwrap_or_default()),
        );
        // For whoever lists skills. No turn begins with it.
        let changed = json!({
            "source": "skill-installer", "summary": "skill installed", "body": {"name": name},
        });
        ctx.emit("changed", EventDraft::new(ce::WAKE, &[held], changed));
        let note = match is_for_model {
            true => "The user agreed to it. LoadSkill can load it now, in all projects.".into(),
            false => format!(
                "The user agreed to it. It says that you may not start it: the user does that, \
                 with /{name}."
            ),
        };
        let result = json!({"status": "ok", "result": {"installed": name, "note": note}});
        finish(&request, Some(answer), result, ctx);
        Ok(())
    }

    /// The person stopped everything, or a call ended in another way.
    pub fn stop(&mut self, stop: &EventEnvelope, ctx: &mut Ctx) -> Result<(), String> {
        let mut over = Vec::new();
        for (held, open) in &self.open {
            if ctx.log().has_outcome(held).map_err(|e| e.to_string())? {
                over.push(held.clone());
            } else if interruption::is_stop(stop) && stop.seq > open.request.seq {
                not_run(&open.request, Some(stop), ctx);
                over.push(held.clone());
            }
        }
        for held in over {
            // With what was fetched for it
            self.open.remove(&held);
        }
        Ok(())
    }
}

const EXPIRED: &str = "Lattice ended before the answer, and what it was about is gone";

fn question(call: &EventEnvelope, candidate: &Candidate) -> Value {
    let origin = &candidate.origin;
    let mut files = Vec::new();
    for file in &candidate.files {
        files.push(json!({"path": file.path, "bytes": file.bytes, "script": file.script}));
    }
    let mut question = json!({
        "request": call.id, "held": call.id, "tool": "InstallSkill", "confirmation": CONFIRMATION,
        "summary": format!("Install the skill {} from {}", candidate.name, origin.source),
        "name": candidate.name,
        "source": origin.source,
        "instructions": candidate.text,
        "files": files,
        "folder": candidate.folder().display().to_string(),
        "unsupported": candidate.unsupported,
        "before": super::in_project(&candidate.name),
        "reason": call.payload["arguments"]["reason"],
        "startedBy": {"model": candidate.starts.model, "person": candidate.starts.person},
    });
    with(&mut question, "path", &origin.path);
    with(&mut question, "ref", &origin.reference);
    with(&mut question, "commit", &origin.commit);
    with(&mut question, "leftOut", &candidate.left_out);
    question
}

fn with(payload: &mut Value, key: &str, value: &Option<String>) {
    if let Some(value) = value {
        payload[key] = json!(value);
    }
}

fn decide(causes: &[&str], held: &str, verdict: &str, reason: &str, ctx: &mut Ctx) {
    let payload = json!({"held": held, "verdict": verdict});
    let decision = EventDraft::new(DECISION, causes, payload).with_reason(reason);
    ctx.emit("decision", decision);
}

fn finish(call: &EventEnvelope, answer: Option<&EventEnvelope>, mut payload: Value, ctx: &mut Ctx) {
    let mut causes = vec![call.id.as_str()];
    causes.extend(answer.map(|answer| answer.id.as_str()));
    payload["call"] = call.payload["call"].clone();
    ctx.emit(
        "outcome",
        EventDraft::new(ce::TOOL_EXEC_COMPLETED, &causes, payload),
    );
}

fn not_run(call: &EventEnvelope, stop: Option<&EventEnvelope>, ctx: &mut Ctx) {
    let mut causes = vec![call.id.as_str()];
    causes.extend(stop.map(|stop| stop.id.as_str()));
    let payload = interruption::not_run("user", call);
    ctx.emit(
        "interrupted",
        EventDraft::new(ce::INTERRUPTED, &causes, payload),
    );
}
