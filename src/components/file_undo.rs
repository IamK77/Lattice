//! Takes changes to files back when the person asks for it.
//!
//! The request with everything that they confirmed is an event before it gets
//! here. Each file is told of like any other change, before it is touched, and
//! the end says what became of all of them. If Lattice ends in between, nothing
//! goes on by itself: the next start says how far it came, and the person can
//! ask for the rest, or take back what was done of it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::contracts::component::{ComponentManifest, EffectSurface, PortDecl, RuntimeKind};
use crate::contracts::core_events as ce;
use crate::contracts::event::{EventDraft, EventEnvelope, EventTypeDecl};
use crate::kernel::host::{Component, Ctx};
use crate::undo::{self, Arrival, Back, Originals, Plan, Request, Why};
use crate::LogReader;

use super::file_change::{self, Ledger};
use super::settings;

pub const NAME: &str = "file-undo";
pub const CHANNEL: &str = "file.undo";

/// A file is about to go back. The first cause is the request.
pub const FILE_RETURN: &str = "file.return";

/// Changes were taken back, or not. The first cause is the request.
pub const UNDONE: &str = "file.undone";

/// The model is told of so many files by name.
const NAMED: usize = 50;

pub fn manifest() -> ComponentManifest {
    ComponentManifest {
        name: NAME.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        runtime: RuntimeKind::Inproc,
        entry: format!("builtin:{NAME}"),
        inputs: vec![PortDecl::new("request", &[ce::EXTERNAL_INPUT])],
        outputs: vec![
            // Read off the ledger; no wire needed
            PortDecl::new("state", &[FILE_RETURN, UNDONE]),
            PortDecl::new("wake", &[ce::WAKE]),
        ],
        events: declarations(),
        capabilities: Some(EffectSurface {
            reads: vec!["*".into()],
            writes: vec!["*".into()],
            ..Default::default()
        }),
        // A disk may hang. Between two files this is looked at.
        handle_timeout_ms: Some(600_000),
        ..Default::default()
    }
}

fn declarations() -> Vec<EventTypeDecl> {
    let state = |description: &str| {
        json!({
            "type": ["object", "null"],
            "description": description,
            "required": ["sha256", "bytes"],
            "properties": {
                "sha256": {"type": "string"},
                "bytes": {"type": "integer"},
                "mode": {"type": "integer", "description": "permission bits"},
            },
        })
    };
    let back = json!({
        "type": "object",
        "required": ["path", "before", "after"],
        "properties": {
            "path": {"type": "string"},
            "before": state("null if there is no file now"),
            "after": state("null if the file is removed"),
            "newDirectories": {
                "type": "array",
                "items": {"type": "string"},
                "description": "that are made for the file, the outermost first",
            },
        },
    });
    let done = json!({
        "type": "object",
        "required": ["files"],
        "properties": {
            "request": {"type": "string", "description": "as whoever asked named it"},
            "files": {
                "type": "array",
                "items": {
                    "type": "object",
                    "required": ["path", "done"],
                    "properties": {
                        "path": {"type": "string"},
                        "done": {"type": "boolean"},
                        "removed": {"type": "boolean", "description": "there is no file now"},
                        "why": {"type": "string", "description": "why it is not done"},
                        "damaged": {
                            "type": "boolean",
                            "description": "it has only a beginning of what it was to get",
                        },
                    },
                },
            },
            "directories": {
                "type": "array",
                "items": {"type": "string"},
                "description": "that were empty and are removed",
            },
            "cutShort": {
                "type": "boolean",
                "description": "Lattice ended in between, and found this out afterwards",
            },
            "error": {"type": "string", "description": "why nothing was done"},
        },
    });
    vec![
        EventTypeDecl::new(
            FILE_RETURN,
            "A file is about to go back to what it was. What is in it now is kept",
        )
        .with_schema(back),
        EventTypeDecl::new(
            UNDONE,
            "Changes to files were taken back, as far as this says",
        )
        .with_schema(done),
    ]
}

#[derive(serde::Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct Settings {
    /// Whose requests count: the frontend instances
    controllers: Vec<String>,
    /// The kernel's
    #[serde(rename = "prompt")]
    _prompt: settings::NotOurs,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            controllers: vec!["ui".to_string()],
            _prompt: None,
        }
    }
}

pub struct FileUndo {
    settings: Result<Settings, String>,
}

impl FileUndo {
    pub fn from_config(config: Option<&Value>) -> Self {
        Self {
            settings: settings::read(config),
        }
    }
}

/// What became of one file.
struct Outcome {
    file: Back,
    result: Result<(), Why>,
}

impl Component for FileUndo {
    /// A request that nobody ended belongs to a process that is gone.
    fn restore(&mut self, ctx: &mut Ctx) {
        match cut_short(ctx.log()) {
            Ok(Some((id, request, outcomes))) => {
                tell(&id, &request, &outcomes, &[], true, ctx);
            }
            Ok(None) => {}
            Err(error) => ctx.fail("look for changes taken back", error.to_string(), &[]),
        }
    }

    fn handle(&mut self, _port: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        if event.payload["channel"] != CHANNEL {
            return;
        }
        let may_ask = |settings: &Settings| settings.controllers.contains(&event.source);
        if let Some(arrival) = event.payload.get("arrival") {
            // Nothing is undone here, so there is nothing to answer
            let arrival = serde_json::from_value(arrival.clone()).ok();
            if let Some(arrival) = arrival.filter(|_| self.settings.as_ref().is_ok_and(may_ask)) {
                tell_arrival(&event.id, &arrival, ctx);
            }
            return;
        }
        let request = match &self.settings {
            Err(problem) => Err(format!("`{NAME}` has settings that are wrong: {problem}")),
            Ok(settings) if !may_ask(settings) => {
                Err(format!("{} may not ask for this", event.source))
            }
            Ok(_) => serde_json::from_value(event.payload.clone()).map_err(|e| e.to_string()),
        };
        let done = request.and_then(|request: Request| {
            let log = ctx.log();
            let ledger = log.path().ok_or("this conversation is not on disk")?;
            let plan = undo::plan(log, request.since).map_err(|error| error.to_string())?;
            let originals = Originals::of(ledger);
            Ok((request, plan, originals))
        });
        let (request, plan, originals) = match done {
            Ok(done) => done,
            Err(error) => {
                let mut payload = json!({"files": [], "error": error});
                if let Some(request) = event.payload["request"].as_str() {
                    payload["request"] = json!(request);
                }
                ctx.emit("state", EventDraft::new(UNDONE, &[&event.id], payload));
                return;
            }
        };
        let mut outcomes = Vec::new();
        let record = Ledger {
            kind: FILE_RETURN,
            event,
            ctx,
        };
        for file in &request.files {
            let result = match ctx.cancelled() {
                true => Err(Why::Stopped),
                false => take_back(file, &plan, &originals, &record),
            };
            let file = file.clone();
            outcomes.push(Outcome { file, result });
        }
        // Only those that the person was told of, and that a change of ours made
        let made = request.directories.iter();
        let made = made.filter(|directory| plan.directories.contains(directory));
        // The innermost come first. One that is not empty is not removed.
        let removed: Vec<_> = made
            .filter(|directory| !ctx.cancelled() && std::fs::remove_dir(directory).is_ok())
            .map(|directory| directory.as_path())
            .collect();
        tell(&event.id, &request, &outcomes, &removed, false, ctx);
    }
}

/// `file` as the person confirmed it, if that is still what `plan` says.
fn take_back(file: &Back, plan: &Plan, originals: &Originals, record: &Ledger) -> Result<(), Why> {
    let Some(now) = plan.back.iter().find(|now| now.path == file.path) else {
        let left = plan.left.iter().find(|left| left.path == file.path);
        return match left {
            Some(left) => Err(left.why.clone()),
            // It is as it is to be already
            None => Ok(()),
        };
    };
    let is_same = undo::same(&now.from, &file.from) && undo::same(&now.to, &file.to);
    if !is_same {
        return Err(Why::Changed);
    }
    let content = match &now.to {
        Some(to) => Some(originals.read(to)?),
        None => None,
    };
    file_change::put_back(now, content.as_deref(), record)
}

/// The ledger of what was done, and the model at its next turn. It would go on
/// with files that are not there any more.
fn tell(
    id: &str,
    request: &Request,
    outcomes: &[Outcome],
    directories: &[&Path],
    cut_short: bool,
    ctx: &mut Ctx,
) {
    let files: Vec<_> = outcomes
        .iter()
        .map(|Outcome { file, result }| {
            let mut told = json!({"path": file.path, "done": result.is_ok()});
            match result {
                Ok(()) if file.to.is_none() => told["removed"] = json!(true),
                Ok(()) => {}
                Err(why) => {
                    told["why"] = json!(why.to_string());
                    if matches!(why, Why::Damaged(_)) {
                        told["damaged"] = json!(true);
                    }
                }
            }
            told
        })
        .collect();
    let mut payload = json!({
        "request": request.request, "files": files, "directories": directories,
    });
    if cut_short {
        payload["cutShort"] = json!(true);
    }
    ctx.emit("state", EventDraft::new(UNDONE, &[id], payload));
    if outcomes.is_empty() {
        // Only empty folders are gone. That is nothing the model would miss.
        return;
    }

    let names = |done: bool, removed: bool| -> Vec<&Path> {
        let these = outcomes.iter().filter(|outcome| {
            outcome.result.is_ok() == done && (!done || outcome.file.to.is_none() == removed)
        });
        these.map(|outcome| outcome.file.path.as_path()).collect()
    };
    let (back, removed, left) = (names(true, false), names(true, true), names(false, false));
    let count = |n: usize| count(n, "file");
    let mut summary = match cut_short {
        true => format!(
            "Taking back was cut short when Lattice ended: {} of {} went back. In /undo, the \
             same message goes on with the rest, and the entry of this one takes it back",
            back.len() + removed.len(),
            count(outcomes.len()),
        ),
        false => {
            let done = count(back.len() + removed.len());
            match request.is_undo {
                true => format!("An undo was taken back: {done} as before it"),
                false => format!(
                    "What Write and Edit did to {done} since \u{201c}{}\u{201d} was taken back",
                    request.before
                ),
            }
        }
    };
    if !left.is_empty() && !cut_short {
        summary += &format!(", and {} stayed as it is", count(left.len()));
    }
    let note = json!({
        "source": "undo",
        "summary": summary + ".",
        "body": {
            "note": "The user did this. Read a file again before you change it.",
            "wentBack": shown(&back),
            "removed": shown(&removed),
            "stayed": shown(&left),
        },
        "quiet": true,
    });
    ctx.emit("wake", EventDraft::new(ce::WAKE, &[id], note));
}

/// For the model of a conversation that the person has come to.
fn tell_arrival(id: &str, arrival: &Arrival, ctx: &mut Ctx) {
    let done = &arrival.done_since;
    if done.is_empty() {
        return;
    }
    let commands: Vec<_> = done.commands.iter().map(|ran| &ran.command).collect();
    let mut parts = Vec::new();
    if !done.files.is_empty() {
        let are = if done.files.len() == 1 { "is" } else { "are" };
        let files = count(done.files.len(), "file");
        parts.push(format!("{files} {are} different now"));
    }
    if !done.commands.is_empty() {
        parts.push(format!("{} ran", count(done.commands.len(), "command")));
    }
    if done.experts > 0 {
        parts.push(format!("{} worked", count(done.experts, "expert")));
    }
    let parts = parts.join(", ");
    let summary = match arrival.is_new {
        true => format!(
            "This conversation goes on from an earlier point. After it, {parts}. That is not \
             undone."
        ),
        false => format!(
            "The user was in another conversation that goes on from an earlier point of this one. \
             There, {parts}."
        ),
    };
    let note = json!({
        "source": "undo",
        "summary": summary,
        "body": {
            "note": "Read a file again before you rely on what you know of it.",
            "differentFiles": shown(&done.files),
            "commands": shown(&commands),
        },
        "quiet": true,
    });
    ctx.emit("wake", EventDraft::new(ce::WAKE, &[id], note));
}

fn count(n: usize, what: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{n} {what}{s}")
}

fn shown<T: serde::Serialize>(names: &[T]) -> Value {
    let mut shown: Vec<_> = names.iter().take(NAMED).map(|name| json!(name)).collect();
    if let Some(more) = names.len().checked_sub(NAMED + 1) {
        shown.push(json!(format!("and {} more", more + 1)));
    }
    shown.into()
}

/// The last request, if Lattice ended before it was through, with what the files
/// say about it. One that had not come to its first file has done nothing.
fn cut_short(log: &LogReader) -> std::io::Result<Option<(String, Request, Vec<Outcome>)>> {
    let shared = log.shared()?;
    // One is done after the other, so the newest tells. This reads no bodies:
    // most conversations have no undo, and it goes through all of them.
    let newest = log.scan_back_headers(|header, _| {
        Ok(match header.event_type.as_str() {
            // What a branch shares is the business of the conversation it is from
            _ if header.seq <= shared => Some(None),
            UNDONE => Some(None),
            FILE_RETURN => Some(header.causes.first().cloned()),
            _ => None,
        })
    })?;
    let Some(id) = newest.flatten() else {
        return Ok(None);
    };
    let Some(request) = log.get(&id)? else {
        return Ok(None);
    };
    let Ok(request) = serde_json::from_value::<Request>(request.payload) else {
        return Ok(None);
    };
    let mut announced = HashSet::new();
    log.scan_back_types(&[FILE_RETURN], |event, _| {
        if event.causes.first() != Some(&id) {
            return Ok(Some(()));
        }
        let path = event.payload["path"].as_str().unwrap_or_default();
        announced.insert(PathBuf::from(path));
        Ok(None)
    })?;
    let outcomes = request.files.iter().map(|file| {
        let result = match file_change::state_of(&file.path) {
            Ok(now) if undo::same(&now, &file.to) => Ok(()),
            Ok(now) if undo::same(&now, &file.from) => Err(Why::Stopped),
            Ok(_) if announced.contains(&file.path) => Err(Why::Unclear(None)),
            Ok(_) => Err(Why::Changed),
            Err(why) => Err(why),
        };
        let file = file.clone();
        Outcome { file, result }
    });
    let outcomes = outcomes.collect();
    Ok(Some((id, request, outcomes)))
}
