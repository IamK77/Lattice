//! fs-watch — the event-driven wake source: `Watch` puts an OS file-system
//! notification (inotify / FSEvents / kqueue, via the notify crate) on a path
//! and injects a `core.input.wake` when the path actually changes. The
//! event-driven counterpart of a polling monitor (a repeating timer + a `Run`
//! check): zero empty wake-ups, second-level reaction, no clock.
//!
//! Same two generic capabilities as every wake source — injection wakes the
//! loop, and the injector moves into a background thread. The kernel still
//! knows no word for "monitoring".
//!
//! Every fire is caused by the `Watch` call that armed it, so the ledger
//! answers "why did this turn run: watch N on that path, set by that call".
//! Bursts are coalesced (`debounce_ms`); `max_fires` bounds a noisy path.
//! Watches are standing subscriptions and pure data, so `restore` re-arms
//! every live one (not unwatched, not out of fires, path still present) on
//! reopen, continuing its fire count.
//!
//! [`arm_standing`] is the reusable half: any component may put a watch on
//! its own data directories and have the fires injected through one of its
//! own ports (the skill library watches its skill folders this way — wired
//! back to itself, no model turn involved).

use crate::background_aliases::{
    operations::{self, LiveTargets},
    Kind as BackgroundKind,
};
use std::collections::{BTreeSet, HashSet};
use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::{json, Value};

use crate::contracts::component::{ComponentManifest, EffectSurface, PortDecl, RuntimeKind};
use crate::contracts::core_events as ce;
use crate::contracts::event::{EventDraft, EventEnvelope};
use crate::kernel::host::{Component, Ctx, Injector};

pub const NAME: &str = "fs-watch";

pub fn tool_decls() -> Vec<Value> {
    vec![
        json!({
            "name": "Watch",
            "description": "Watch a file or directory: you are woken (like a new message) \
                the moment it actually changes — event-driven, no polling, no empty \
                wake-ups. Use it to monitor a log for new lines, a build directory for \
                artifacts, a dropbox for incoming files. Bursts of changes within \
                debounce_ms (default 200) arrive as ONE wake listing the changed paths. \
                max_fires (default 100) bounds a noisy path. Returns a watch id; stop \
                with unwatch.",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "recursive": {"type": "boolean"},
                    "debounce_ms": {"type": "integer"},
                    "max_fires": {"type": "integer"},
                    "note": {},
                },
                "required": ["path"],
            },
            "effects": {"reads": ["<watched path>"], "reversible": true},
            // Starts a long-lived wake source
            "async": "always",
        }),
        json!({
            "name": "Unwatch",
            "description": "Stop a watch by its exact short reference in this stream or its legacy numeric id.",
            "parameters": {
                "type": "object",
                "properties": {"watch": {"oneOf":[{"type":"integer"},{"type":"string","pattern":"^[0-9a-f]{8,64}$"}]}},
                "required": ["watch"],
            },
            "effects": {"reversible": true},
        }),
    ]
}

pub fn manifest() -> ComponentManifest {
    ComponentManifest {
        name: NAME.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        runtime: RuntimeKind::Inproc,
        entry: format!("builtin:{NAME}"),
        inputs: vec![PortDecl::new("execute", &[ce::TOOL_EXEC_STARTED])],
        outputs: vec![
            PortDecl::new("outcome", &[ce::TOOL_EXEC_COMPLETED]),
            // A watch fires by waking the loop — wire to the loop's input
            PortDecl::new("wake", &[ce::WAKE]),
        ],
        events: Vec::new(),
        default_wiring: Vec::new(),
        capabilities: Some(EffectSurface {
            reads: vec!["<watched path>".to_string()],
            reversible: true,
            ..Default::default()
        }),
        implements: vec!["tool-provider".to_string()],
        tools: tool_decls(),
        prompt: Some(
            "When what you are waiting for is a file appearing or changing, `Watch` it \
             rather than polling on a timer: it wakes you on the change itself."
                .to_string(),
        ),
        handle_timeout_ms: None,
        ..Default::default()
    }
}

pub struct FsWatch {
    next_id: u64,
    /// Shared with every watch thread; an id here means "stop firing"
    cancelled: Arc<Mutex<HashSet<u64>>>,
    targets: LiveTargets,
    exclusive: bool,
}

impl FsWatch {
    pub fn from_config(config: Option<&Value>) -> Self {
        Self {
            next_id: 1,
            cancelled: Arc::default(),
            targets: LiveTargets::default(),
            exclusive: config
                .and_then(|c| c.get("exclusive"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
        }
    }

    fn watch(&mut self, args: &Value, started_id: &str, ctx: &mut Ctx) -> Value {
        let Some(path) = args["path"].as_str() else {
            return error("tool.bad_arguments", "watch needs a 'path'", "request");
        };
        if !Path::new(path).exists() {
            return error(
                "watch.no_such_path",
                &format!("path does not exist: {path}"),
                "request",
            );
        }
        let id = self.next_id;
        self.next_id += 1;
        match self.arm(id, 0, args, path, Some(started_id.to_string()), ctx) {
            Ok(unwatched) if unwatched.is_empty() => json!({"status": "ok", "result": {
                "watch": id,
                "path": path,
                "note": "watching — a change on this path wakes you",
            }}),
            Ok(unwatched) => json!({"status": "ok", "result": {
                "watch": id,
                "path": path,
                "note": format!(
                    "watching — a change on this path wakes you, but {} path(s) could not be \
                     fully watched",
                    unwatched.len()
                ),
                "unwatched": unwatched.iter().take(20).collect::<Vec<_>>(),
            }}),
            Err(e) => error(
                "watch.failed",
                &format!("cannot watch {path}: {e}"),
                "environment",
            ),
        }
    }

    /// Put the OS notification on the path and hand everything to a firing
    /// thread. One shape for a fresh `Watch` and a restored re-arm, so the
    /// two can never drift. Returns the paths that could not be watched.
    fn arm(
        &self,
        id: u64,
        fired_already: u64,
        args: &Value,
        path: &str,
        started: Option<String>,
        ctx: &mut Ctx,
    ) -> Result<Vec<String>, notify::Error> {
        let recursive = if args["recursive"].as_bool().unwrap_or(true) {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        let (watcher, rx, unwatched) = os_watch(&[path.to_string()], recursive)?;
        let injector = ctx.injector();
        let cancelled = Arc::clone(&self.cancelled);
        let debounce = args["debounce_ms"].as_u64().unwrap_or(200);
        let max_fires = args["max_fires"].as_u64().unwrap_or(100).max(1);
        let note = args["note"].clone();
        let path = path.to_string();
        let target = started
            .as_deref()
            .map(|creation| self.targets.track(id, creation));
        std::thread::spawn(move || {
            let _target = target;
            fire_loop(
                watcher,
                rx,
                &injector,
                "wake",
                FireIdentity {
                    watch: json!(id),
                    source: format!("watch:{id}"),
                    path,
                    causes: started,
                    note,
                },
                debounce,
                fired_already,
                max_fires,
                move || cancelled.lock().unwrap().contains(&id),
            );
        });
        Ok(unwatched)
    }

    fn unwatch(&self, args: &Value) -> Value {
        match args["watch"].as_u64() {
            Some(id) => {
                self.cancelled.lock().unwrap().insert(id);
                json!({"status": "ok", "result": {"watch": id, "note": "stopped"}})
            }
            None => error(
                "tool.bad_arguments",
                "unwatch needs a numeric 'watch' id",
                "request",
            ),
        }
    }
}

impl Component for FsWatch {
    /// Watches are standing subscriptions and pure data: on reopen, re-arm
    /// every one that is still live — not unwatched, not out of fires, its
    /// path still present — continuing the fire count where the dead process
    /// stopped. (Timers resurrect only their repeating kind; a watch IS the
    /// repeating kind by nature.)
    fn restore(&mut self, ctx: &mut Ctx) {
        let restored = match super::subscription_history::recover(
            ctx.log(),
            super::subscription_history::Kind::Watch,
        ) {
            Ok(restored) => restored,
            Err(error) => {
                ctx.fail("restore file watches", error.to_string(), &[]);
                return;
            }
        };
        if let Some(reason) = restored.cold_reason {
            eprintln!("slow recovery for file watches: {reason}");
        }
        let state = restored.state;
        for watch in &state.left {
            let (id, path) = (watch.id, &watch.arguments["path"]);
            let body = json!({"watch": id, "path": path});
            let source = format!("watch:{id}");
            let what = format!("Watch {id} of {path}");
            let note = restored.branch.note(&source, &what, body, &watch.cause);
            if let Some(note) = note {
                ctx.emit("wake", note);
            }
        }
        // Required history reads finish before any OS watch is armed.
        for watch in state.live {
            let Some(path) = watch.arguments["path"].as_str() else {
                continue;
            };
            if !Path::new(path).exists() {
                continue;
            }
            let _ = self.arm(
                watch.id,
                watch.fired,
                &watch.arguments,
                path,
                Some(watch.cause),
                ctx,
            );
        }
        self.next_id = state.next_id;
    }

    fn handle(&mut self, _port: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        let tool = event.payload["tool"].as_str().unwrap_or("");
        let mine = matches!(tool, "Watch" | "Unwatch");
        if !mine && !self.exclusive {
            return; // fan-out convention: silence on foreign tools
        }
        let args = &event.payload["arguments"];
        let mut payload = match tool {
            "Watch" => self.watch(args, &event.id, ctx),
            "Unwatch" => match operations::validate(
                &event.payload,
                &event.stream,
                BackgroundKind::Watch,
                args["watch"].as_u64(),
                self.targets.creation(args["watch"].as_u64()).as_deref(),
            ) {
                Ok(()) => self.unwatch(args),
                Err(message) => operations::failure(message),
            },
            _ => error("tool.unknown", &format!("unknown tool: {tool}"), "request"),
        };
        payload["call"] = event.payload["call"].clone();
        ctx.emit(
            "outcome",
            EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[&event.id], payload),
        );
    }
}

// ── The reusable half ───────────────────────────────────

/// Arm a standing, uncancellable watch over several paths for the lifetime
/// of the process, injecting each coalesced burst as a WAKE through `port`
/// of the injector's own instance. For components watching their own data
/// directories (the skill library watching its skill folders); missing paths
/// are skipped. Fires carry no causes (nothing on the ledger armed them —
/// they are root events, like user input).
pub fn arm_standing(injector: Injector, port: &str, paths: &[String], debounce_ms: u64) {
    let existing: Vec<String> = paths
        .iter()
        .filter(|p| Path::new(p).exists())
        .cloned()
        .collect();
    if existing.is_empty() {
        return;
    }
    let Ok((watcher, rx, _)) = os_watch(&existing, RecursiveMode::Recursive) else {
        return; // no notification backend: the standing watch is best-effort
    };
    let port = port.to_string();
    let label = existing.join(", ");
    std::thread::spawn(move || {
        fire_loop(
            watcher,
            rx,
            &injector,
            &port,
            FireIdentity {
                watch: Value::Null,
                source: "standing".to_string(),
                path: label,
                causes: None,
                note: Value::Null,
            },
            debounce_ms,
            0,
            10_000,
            || false,
        );
    });
}

// ── Shared machinery ────────────────────────────────────

struct FireIdentity {
    /// The tool-assigned id (Null for a standing watch)
    watch: Value,
    source: String,
    path: String,
    /// The watch call this fire is caused by (None = root event)
    causes: Option<String>,
    note: Value,
}

/// Put the OS notification on the paths; events arrive on the receiver. The
/// list names the paths below them that could not be watched: notify reports
/// those as errors before `watch` returns and keeps the rest.
#[allow(clippy::type_complexity)]
fn os_watch(
    paths: &[String],
    mode: RecursiveMode,
) -> Result<(RecommendedWatcher, Receiver<notify::Event>, Vec<String>), notify::Error> {
    let (tx, rx) = std::sync::mpsc::channel();
    let (error_tx, errors) = std::sync::mpsc::channel();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let _ = match res {
            Ok(event) => tx.send(event).is_ok(),
            Err(error) => error_tx.send(error).is_ok(),
        };
    })?;
    let mut unwatched = BTreeSet::new();
    for path in paths {
        // notify reports paths as registered; keep the recorded ones absolute.
        let path = std::path::absolute(path)?;
        watcher.watch(&path, mode)?;
        for error in errors.try_iter() {
            // Other kinds lose nothing: a symbolic link loop leads back into the tree.
            if !matches!(error.kind, notify::ErrorKind::Io(_)) {
                continue;
            }
            if error.paths.is_empty() {
                // kqueue does not name a link to a directory it cannot read.
                unwatched.insert(path.display().to_string());
            }
            unwatched.extend(error.paths.iter().map(|path| path.display().to_string()));
        }
    }
    Ok((watcher, rx, unwatched.into_iter().collect()))
}

/// Only content-affecting changes fire; reads and metadata chatter do not.
fn relevant(event: &notify::Event) -> bool {
    use notify::EventKind;
    matches!(
        event.kind,
        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
    )
}

/// The firing loop shared by tool watches, restored re-arms and standing
/// watches — one shape, so they can never drift. Blocks on the OS channel
/// (checking `stop` twice a second), coalesces each burst for `debounce_ms`,
/// then injects ONE wake naming the changed paths.
#[allow(clippy::too_many_arguments)]
fn fire_loop(
    watcher: RecommendedWatcher,
    rx: Receiver<notify::Event>,
    injector: &Injector,
    port: &str,
    identity: FireIdentity,
    debounce_ms: u64,
    fired_already: u64,
    max_fires: u64,
    stop: impl Fn() -> bool,
) {
    // Owned by this thread; dropping it removes the OS subscription
    let _watcher = watcher;
    let mut fires = fired_already;
    loop {
        // Wait for the first relevant change, polling the stop flag
        let first = loop {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(event) if relevant(&event) => break event,
                Ok(_) => continue,
                Err(RecvTimeoutError::Timeout) => {
                    if stop() {
                        return;
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        };
        // Coalesce the burst: everything within a FIXED window from the first
        // event is one fire. Fixed, not sliding — a path under continuous
        // change (a busy log) still fires once per window instead of waiting
        // forever for a lull.
        let mut changed: BTreeSet<String> = BTreeSet::new();
        collect_paths(&mut changed, &first);
        let window_closes = std::time::Instant::now() + Duration::from_millis(debounce_ms);
        loop {
            let now = std::time::Instant::now();
            if now >= window_closes {
                break;
            }
            match rx.recv_timeout(window_closes - now) {
                Ok(event) if relevant(&event) => collect_paths(&mut changed, &event),
                Ok(_) => continue,
                Err(_) => break,
            }
        }
        if stop() {
            return;
        }
        fires += 1;
        let listed: Vec<&String> = changed.iter().take(20).collect();
        let causes: Vec<&str> = identity.causes.iter().map(String::as_str).collect();
        injector.emit(
            port,
            EventDraft::new(
                ce::WAKE,
                &causes,
                json!({
                    "source": format!("fswatch:{}", identity.source),
                    "summary": format!(
                        "{} changed (#{fires}): {} path(s)",
                        identity.path,
                        changed.len()
                    ),
                    "body": {
                        "watch": identity.watch,
                        "path": identity.path,
                        "fire": fires,
                        "changed": listed,
                        "note": identity.note,
                    },
                }),
            ),
        );
        if fires >= max_fires {
            return;
        }
    }
}

fn collect_paths(into: &mut BTreeSet<String>, event: &notify::Event) {
    for path in &event.paths {
        into.insert(path.display().to_string());
    }
}

fn error(code: &str, message: &str, blame: &str) -> Value {
    json!({"status": "error", "error": {
        "code": code,
        "message": message,
        "blame": blame,
        "retryable": false,
        "transient": false,
    }})
}
