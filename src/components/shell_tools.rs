//! The `Run` tool: execute a bash command. This is the `executes` effect
//! surface made real — the most dangerous kind, and exactly what an
//! effects-policy gate exists to hold. The tool declares `executes: true`;
//! whether it is allowed to run at all is the policy's call, not this
//! component's.
//!
//! No path or command confinement lives here: bash can `cd` and reach
//! anything the process can. There is no sandbox yet (WASM is future work).
//!
//! A command is waited for inside its delivery, however long it takes, so the
//! kernel knows the call is still being worked on. Cancellation kills it for as
//! long as that lasts. A command in the background runs independently;
//! interrupting the conversation does not kill it. Its pid/process group
//! remains available for explicit stopping.
//!
//! An `unattended` instance belongs to a run that ends with its answer, with
//! nobody at a terminal. It has no background, because no later turn could be
//! woken; its commands have an empty input and no terminal to ask on; and what
//! they leave running stops when the instance does.

mod capture;
mod leftovers;
mod recovery;
mod requests;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::contracts::component::{ComponentManifest, EffectSurface, PortDecl, RuntimeKind};
use crate::contracts::core_events as ce;
use crate::contracts::event::{EventDraft, EventEnvelope, EventTypeDecl};
use crate::kernel::host::{Component, Ctx};
use leftovers::Leftovers;
use requests::{Asked, Requests};

use super::{place, settings};

pub const NAME: &str = "shell-tools";

/// A command's process is running, caused by the request it runs for. That
/// request alone does not say so: a gate may still be holding it.
pub const COMMAND_STARTED: &str = "shell.command_started";

/// The `core.input.external` channel for moving a waiting command to the
/// background. `started` in the payload names the request the command runs for,
/// the first cause of its [`COMMAND_STARTED`].
pub const MOVE_CHANNEL: &str = "shell.move_to_background";

/// The kernel's clock for one delivery. A command may take as long as it needs,
/// so this is only further away than any command goes: with no deadline at all
/// the kernel would report every quiet wait as a stall.
const WAIT_LIMIT_MS: u64 = 30 * 24 * 60 * 60 * 1_000;

// Both default and workspace-specific fragments keep the same workflow rules.
const RUN_GUIDANCE: &str =
    "A non-zero exit from `Run` comes back as data for you to read, not as an \
     error: the command ran, and what it said is the answer. Do not rerun a \
     command merely to recover omitted output; read its saved logs instead. \
     Run saves complete output itself; do not redirect it merely to preserve a log. \
     By default Run waits for the result, however long the command takes. Use \
     background=true only when you have independent work to continue, or are starting \
     a persistent service, which would otherwise never return. The user may move a \
     waiting command to the background; its result then says so. \
     Completion arrives as a wake; do not poll for completion.";

/// The same for a run that nobody watches.
const UNATTENDED_GUIDANCE: &str =
    "A non-zero exit from `Run` comes back as data for you to read, not as an \
     error: the command ran, and what it said is the answer. Do not rerun a \
     command merely to recover omitted output; read its saved logs instead. \
     Run saves complete output itself; do not redirect it merely to preserve a log. \
     Run waits for the result, however long the command takes. There is no \
     background here: start a server with `&` if later commands need it, and it \
     is stopped when this run ends.";

pub fn tool_decls() -> Vec<Value> {
    vec![json!({
        "name": "Run",
        "description": "Run a bash command and return its stdout, stderr and exit code. \
            A non-zero exit is reported as data, not a tool error. Long output keeps its \
            HEAD and its TAIL; full output is streamed to the returned log paths. \
            Read or Grep those files for omitted output; do not rerun the command to recover it. \
            Logs marked complete=false are partial; background logs remain live until sealed. \
            By default this waits until the command exits, however long that takes, and a \
            conversation interrupt stops the command. Set background=true only to continue \
            independent work immediately or start a persistent service. The user can also move \
            a waiting command to the background. A command in the background returns a job id \
            and pid, and wakes you with its result when finished. It is NOT stopped by \
            a conversation interrupt; to stop one, run \
            'kill -TERM -<pid>' (the negative pid kills its whole process group). \
            Every result carries the `cwd` it ran in, and each call starts fresh there — \
            a `cd` inside a command does not survive to the next one. To run somewhere \
            else, pass `cwd` rather than prefixing `cd`. The API keys Lattice itself \
            uses, and ANTHROPIC_API_KEY and DEEPSEEK_API_KEY, are not in the environment; a program that needs one gets it if the \
            user starts Lattice with LATTICE_PASS_KEYS=<variable name>.",
        "parameters": {
            "type": "object",
            "properties": {
                "command": {"type": "string"},
                "cwd": {"type": "string", "description": "directory to run in; \
                    defaults to the one every result reports back"},
                "background": {"type": "boolean"},
            },
            "required": ["command"],
        },
        // A shell does not merely EXECUTE: through the program it starts it
        // reads, writes and reaches the network too. Declaring only `executes`
        // let a policy that forbade writes forward this tool anyway — the rule
        // never fired, because the declaration never mentioned writing. The
        // surface must name everything the tool can reach, not the narrowest
        // thing it is usually used for; narrowness is earned by a tool that
        // STRUCTURALLY cannot do more (see `Ls`), never by a wide one
        // describing itself modestly.
        "effects": {
            "executes": true,
            "reads": ["*"],
            "writes": ["*"],
            "network": ["*"],
        },
        // Temporality (与作用面同构的元数据，剥离不发供应商): this tool may run
        // in the background — the fifth tool dimension. optional = caller chooses.
        "async": "optional",
    })]
}

/// `Run` as an `unattended` instance that is kept to `root` offers it.
pub fn unattended_decls(root: &str) -> Vec<Value> {
    let mut tools = tool_decls();
    let run = &mut tools[0];
    run["description"] = json!(format!(
        "Run a bash command and return its stdout, stderr and exit code. A non-zero exit is \
         reported as data, not a tool error. Long output keeps its HEAD and its TAIL; the full \
         output is in the returned log paths, which Read and Grep can open. This waits until the \
         command exits, however long that takes. There is no background: start a server with `&` \
         if later commands need it, and it is stopped when this run ends. The input of a command \
         is empty. Every call starts fresh in {root}, or in `cwd` below it, and the result says \
         where it ran. The API keys Lattice itself uses are not in the environment."
    ));
    run["parameters"]["properties"]
        .as_object_mut()
        .expect("the parameters of Run are an object")
        .remove("background");
    if let Some(run) = run.as_object_mut() {
        run.remove("async");
    }
    tools
}

pub fn manifest() -> ComponentManifest {
    ComponentManifest {
        name: NAME.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        runtime: RuntimeKind::Inproc,
        entry: format!("builtin:{NAME}"),
        inputs: vec![
            PortDecl::new("execute", &[ce::TOOL_EXEC_STARTED]),
            PortDecl::new("answer", &[ce::EXTERNAL_INPUT]),
            PortDecl::new("control", &[ce::INTERRUPTED]),
        ],
        outputs: vec![
            PortDecl::new("outcome", &[ce::TOOL_EXEC_COMPLETED]),
            // A background command wakes the loop when it finishes — wire
            // this to the loop's input, same as a user message
            PortDecl::new("wake", &[ce::WAKE]),
            // For frontends, which read it off the ledger; no wire needed
            PortDecl::new("state", &[COMMAND_STARTED]),
        ],
        events: vec![
            EventTypeDecl::new(COMMAND_STARTED, "A command's process is running").with_schema(
                json!({
                    "type": "object",
                    "required": ["call", "pid", "commandPreview", "background"],
                    "properties": {
                        "call": {},
                        "pid": {"type": "integer"},
                        "commandPreview": {"type": "string"},
                        "background": {
                            "type": "boolean",
                            "description": "asked for by the agent; otherwise the call waits for the command"
                        },
                    },
                }),
            ),
        ],
        default_wiring: Vec::new(),
        capabilities: Some(EffectSurface {
            executes: true,
            reads: vec!["*".to_string()],
            writes: vec!["*".to_string()],
            network: vec!["*".to_string()],
            ..Default::default()
        }),
        implements: vec!["tool-provider".to_string()],
        tools: tool_decls(),
        prompt: Some(
            // Where commands start is now answered where it can be CHECKED —
            // the schema says it and every result reports the directory it ran
            // in — rather than asserted in a prompt the model has no way to
            // verify. Telling it once did not work: 16 of 16 commands in a real
            // session still arrived with `cd <repo> &&` glued to the front.
            RUN_GUIDANCE.to_string(),
        ),
        handle_timeout_ms: Some(WAIT_LIMIT_MS),
        // Several at once. A model that asks for three commands in one turn
        // means them to run together; with one worker the second waits for the
        // first, and a real session spent 90 seconds on three 30-second
        // commands. Safe here because one delivery needs nothing of another.
        concurrency: Some(8),
        ..Default::default()
    }
}

/// The fragment for an instance that was pointed at a specific directory. The
/// manifest's own wording answers the default case (commands start where the
/// process does); a confined instance starts somewhere the environment
/// fragment never named, so it has to name it itself.
pub fn prompt_for(cwd: &str) -> String {
    format!(
        "`Run` starts its commands in {cwd}, which is not your own working directory. \
         That is the one thing here a result cannot teach you before the first call.\n\
         {RUN_GUIDANCE}"
    )
}

pub struct ShellTools {
    settings: Settings,
    /// Why the settings could not be read. Nothing runs until they can be.
    problem: Option<String>,
    /// The assembly says what the prompt has about this instance, if only that
    /// it has nothing
    prompted: bool,
    leftovers: Leftovers,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
struct Settings {
    /// Working directory commands start in (not a boundary — bash can leave)
    cwd: String,
    /// The directory a command has to start in or below. Still no boundary for
    /// the command itself: it keeps `./script` from meaning a script elsewhere
    /// where permission is given by a command's first words.
    root: Option<PathBuf>,
    /// Nobody is there, and the run ends with its answer (see the module note)
    unattended: bool,
    /// Largest stdout/stderr returned; extra is truncated with a marker.
    ///
    /// This is a context budget, not a safety limit. It was 1 MiB, which is
    /// roughly 350k tokens — larger than the window the result has to fit
    /// into, so a single command could put the conversation over the edge
    /// before anything downstream got a say (`tail -20` of a ledger did
    /// exactly that: 131 KB in one result, and the next call's cache hit rate
    /// fell from 99.5% to 26.4%). The context gate only trims once the WHOLE
    /// context crosses its threshold; it has no opinion about one oversized
    /// result, so the bound belongs here.
    max_bytes: usize,
    exclusive: bool,
    /// Whose requests to move a command count: the frontend instances
    controllers: Vec<String>,
    /// The time after which a command used to move to the background by itself.
    /// Older configurations still have it.
    #[serde(rename = "yieldAfterMs")]
    _yield_after_ms: settings::NotOurs,
    /// The kernel's
    #[serde(rename = "prompt")]
    _prompt: settings::NotOurs,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            cwd: ".".to_string(),
            root: None,
            unattended: false,
            max_bytes: 16_384,
            exclusive: false,
            controllers: vec!["ui".to_string()],
            _yield_after_ms: None,
            _prompt: None,
        }
    }
}

struct RunRequest<'a> {
    command: &'a str,
    directory: &'a Path,
    /// The same, for the result
    cwd: &'a str,
    call: Value,
    started_id: &'a str,
    seq: u64,
    background: bool,
}

struct RunningCommand {
    child: Child,
    out: capture::Reader,
    err: capture::Reader,
    live_logs: Value,
}

impl ShellTools {
    pub fn from_config(config: Option<&Value>) -> Self {
        let (settings, problem) = match settings::read(config) {
            Ok(settings) => (settings, None),
            Err(problem) => (Settings::default(), Some(problem)),
        };
        Self {
            settings,
            problem,
            prompted: config.is_some_and(|config| config.get("prompt").is_some()),
            leftovers: Leftovers::default(),
        }
    }

    /// Where a command that asks for `asked` starts.
    fn start_dir(&self, asked: Option<&str>) -> Result<PathBuf, String> {
        let asked = asked.unwrap_or(&self.settings.cwd);
        match &self.settings.root {
            Some(root) => place::resolve(root, &[], asked),
            None => Ok(PathBuf::from(asked)),
        }
    }

    /// The directory to start in, or why this request is not carried out.
    fn ready(&self, event: &EventEnvelope, background: bool) -> Result<PathBuf, Value> {
        if let Some(problem) = &self.problem {
            return Err(settings::refusal(NAME, problem));
        }
        let refuse = |code: &str, message: &str| {
            Err(json!({"status": "error", "error": {
                "code": code, "message": message,
                "blame": "request", "retryable": false, "transient": false,
            }}))
        };
        if background && self.settings.unattended {
            return refuse(
                "tool.bad_arguments",
                "there is no background here: this run ends with your answer, and the command \
                 would be stopped with it. Call Run without `background` and wait for the result",
            );
        }
        self.start_dir(event.payload["arguments"]["cwd"].as_str())
            .or_else(|why| refuse("tool.path_refused", &format!("cannot start there: {why}")))
    }

    fn run(&mut self, request: &RunRequest<'_>, ctx: &mut Ctx) -> Option<Value> {
        let command = request.command;
        let cwd = request.cwd;
        let (out_log, err_log) = match captures(ctx, self.settings.max_bytes) {
            Ok(logs) => logs,
            Err(error) => return Some(error),
        };
        let live_logs =
            json!({"stdout": out_log.live_reference(), "stderr": err_log.live_reference()});
        let mut child = match spawn(command, request.directory, self.settings.unattended) {
            Ok(child) => child,
            Err(e) => {
                return Some(json!({"status": "error", "error": {
                    "code": "tool.spawn_failed",
                    "message": e.to_string(),
                    "blame": "environment",
                    "retryable": false,
                    "transient": false,
                }}))
            }
        };

        // Drain both pipes on their own threads so a chatty command cannot
        // deadlock by filling a pipe while we wait.
        //
        // Into a SHARED buffer, a chunk at a time, rather than reading to the
        // end and handing back the whole thing. The end of a pipe is not the
        // end of the command: `something &` leaves a grandchild holding the
        // same stdout after bash has exited, so a reader waiting for EOF waits
        // for the background process — minutes, or forever, on a call the
        // model thinks is a quick one. That wait outlived the watchman's
        // deadline, ignored the cancellation it raised (there is no way to
        // interrupt a blocking read), and ended with the whole shell instance
        // declared unresponsive: no `Run` for the rest of the session, from
        // one command with an ampersand on the end.
        let out = capture::drain(child.stdout.take().expect("stdout piped"), out_log);
        let errp = capture::drain(child.stderr.take().expect("stderr piped"), err_log);

        // Through the injector, because what `emit` is given leaves only when
        // this delivery ends, and that is when the command has ended.
        ctx.injector().emit(
            "state",
            EventDraft::new(
                COMMAND_STARTED,
                &[request.started_id],
                json!({
                    "call": request.call,
                    "pid": child.id(),
                    "commandPreview": preview(command),
                    "background": request.background,
                }),
            ),
        );

        if request.background {
            self.handoff(
                RunningCommand {
                    child,
                    out,
                    err: errp,
                    live_logs,
                },
                request,
                None,
                ctx,
            );
            return None;
        }
        // One thread decides how this call ends, in this order: a command that
        // has exited gives its result, whatever else was asked meanwhile.
        let controllers = match self.settings.unattended {
            true => &[][..],
            false => &self.settings.controllers,
        };
        let mut requests = Requests::new(request.started_id, request.seq, controllers);
        let cancelled = loop {
            let ended = match self.settings.unattended {
                true => leftovers::ended(&mut child),
                false => child
                    .try_wait()
                    .map(|status| status.map(|status| status.code().unwrap_or(-1))),
            };
            match ended {
                Ok(Some(code)) => break Err(code),
                Ok(None) => {
                    let asked = match ctx.cancelled() {
                        true => Some(Asked::Stop),
                        false => requests.look(ctx.log()),
                    };
                    if asked == Some(Asked::Stop) {
                        kill_group(&mut child);
                        break Ok(());
                    }
                    if let Some(Asked::Move(moved_by)) = asked {
                        self.handoff(
                            RunningCommand {
                                child,
                                out,
                                err: errp,
                                live_logs,
                            },
                            request,
                            Some(&moved_by),
                            ctx,
                        );
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => {
                    kill_group(&mut child);
                    let (stdout, stderr, logs, _) = capture::finish(&out, &errp);
                    return Some(json!({"status": "error", "error": {
                        "code": "tool.wait_failed",
                        "message": e.to_string(),
                        "blame": "environment",
                        "retryable": false,
                        "transient": false,
                    }, "result": {"cwd":cwd,"stdout":stdout,"stderr":stderr,"logs":logs}}));
                }
            }
        };

        // The command is over; the pipe may not be. Give the readers a moment
        // to finish the tail, then take whatever has arrived and say so —
        // waiting on a background process is what must not happen here.
        let (stdout, stderr, logs, still_open) = capture::finish(&out, &errp);
        if self.settings.unattended && cancelled.is_err() {
            self.leftovers.keep(child);
        }
        // Said plainly, because the alternative is a model concluding from an
        // empty result that its command printed nothing.
        let left_running = still_open.then_some(
            "the command left something running in the background; \
             output after this point is not captured",
        );
        Some(match cancelled {
            Ok(()) => {
                json!({"status": "cancelled", "result": {
                    "cwd": cwd, "stdout": stdout, "stderr": stderr,
                    "logs": logs, "note": left_running,
                }})
            }
            // The directory is reported, not merely configured. A model
            // cannot check a claim in its prompt, and a `cd <repo> &&` prefix
            // costs it nothing — so it prefixed one onto every command it ever
            // ran. Telling it where the command actually ran turns that from
            // something it is told into something it has seen. It is also the
            // audit answer: the ledger could not previously say WHERE a
            // command executed.
            Err(code) => json!({"status": "ok", "result": {
                "exit_code": code,
                "cwd": cwd,
                "stdout": stdout,
                "stderr": stderr,
                "logs": logs, "note": left_running,
            }}),
        })
    }

    /// Complete the tool call with a receipt, then deliver the process result
    /// as a wake. `moved_by` is the person's request, if that is why.
    fn handoff(
        &self,
        running: RunningCommand,
        request: &RunRequest<'_>,
        moved_by: Option<&str>,
        ctx: &mut Ctx,
    ) {
        let RunningCommand {
            mut child,
            out,
            err: errp,
            live_logs,
        } = running;
        let cwd = request.cwd;
        let call = &request.call;
        let started_id = request.started_id;
        let job = call.as_str().unwrap_or(started_id).to_string();
        let command_preview = preview(request.command);
        let pid = child.id();
        let mut ack = json!({"status": "ok", "result": {
            "logs": live_logs,
            "background": true,
            "job": job,
            "pid": pid,
            "cwd": cwd,
            "note": "running in the background; you will be woken when it finishes. \
                     Stop it with run(\"kill -TERM -<pid>\").",
        }});
        ack["call"] = call.clone();
        ack["result"]["commandPreview"] = json!(command_preview);
        if let Some(moved_by) = moved_by {
            // Not a cause: the kernel accepts only what this instance was
            // handed, and refusing the receipt would leave the call open.
            ack["result"]["movedBy"] = json!(moved_by);
            ack["result"]["note"] = json!(
                "The user moved this command to the background; it is still running. \
                 You will be woken when it finishes. Stop it with Run(\"kill -TERM -<pid>\")."
            );
        }
        ctx.emit(
            "outcome",
            EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[started_id], ack),
        );

        // The detached waiter: on exit, wake the loop with the result
        let injector = ctx.injector();
        let cwd = cwd.to_string();
        let started = started_id.to_string();
        std::thread::spawn(move || {
            let output = child.wait();
            let (stdout, stderr, logs, still_open) = capture::finish(&out, &errp);
            let (summary, body) = match output {
                Ok(status) => {
                    let code = status.code().unwrap_or(-1);
                    (
                        format!("background command finished: exit {code} — {command_preview}"),
                        json!({
                            "job": job,
                            "commandPreview": command_preview,
                            "exit_code": code,
                            "stdout": stdout, "stderr": stderr, "logs": logs, "cwd": cwd,
                            "note": still_open.then_some("inherited pipes remain open; sealed logs contain only output captured before completion"),
                        }),
                    )
                }
                Err(e) => (
                    format!("background command failed to run: {e}"),
                    json!({"job": job, "error": e.to_string(), "stdout": stdout, "stderr": stderr, "logs": logs, "cwd": cwd}),
                ),
            };
            injector.emit(
                "wake",
                EventDraft::new(
                    ce::WAKE,
                    &[&started],
                    json!({"source": format!("background:{job}"), "summary": summary, "body": body}),
                ),
            );
        });
    }
}

/// Enough of a command to recognise it by, on one line.
fn preview(command: &str) -> String {
    let start = command.chars().take(160);
    start
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// The answer to a call that was interrupted before its command started. The
/// kernel cancels only what is already being handled, and this request may have
/// been queued, or in a gate's hands, when the person said stop.
fn withdrawn(event: &EventEnvelope, ctx: &Ctx) -> Option<Value> {
    // In a process of its own a component sees no ledger, only the cancellation.
    let covered = if ctx.cancelled() || ctx.log().is_empty() {
        Ok(ctx.cancelled())
    } else {
        super::interruption::covers(ctx.log(), event)
    };
    match covered {
        Ok(false) => None,
        Ok(true) => Some(json!({
            "status": "cancelled", "result": "Interrupted before the command started.",
        })),
        Err(error) => Some(json!({"status": "error", "error": {
            "code": "tool.history_read_failed",
            "message": format!("cannot tell whether this call was interrupted: {error}"),
            "blame": "environment", "retryable": false, "transient": false,
        }})),
    }
}

/// Spawn `bash -c <command>` in its OWN process group, so a kill (foreground
/// cancel, or a later `kill -<pid>` from the agent) reaches the whole tree,
/// not just the bash parent. The child's pid is then also its group id.
fn spawn(command: &str, cwd: &Path, unattended: bool) -> std::io::Result<Child> {
    let mut cmd = Command::new("bash");
    cmd.arg("-c")
        .arg(command)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if unattended {
        cmd.stdin(Stdio::null());
    }
    for name in super::child_env::withheld() {
        cmd.env_remove(name);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        if unattended {
            // A session of its own is a group of its own as well, and has no
            // terminal. A program that opens `/dev/tty` to ask for a password
            // fails; from the background of this one it would be stopped there,
            // and waited for without end.
            // SAFETY: `setsid` is a system call that allocates nothing
            unsafe {
                cmd.pre_exec(|| match libc::setsid() {
                    -1 => Err(std::io::Error::last_os_error()),
                    _ => Ok(()),
                });
            }
        } else {
            cmd.process_group(0);
        }
    }
    cmd.spawn()
}

/// Kill a child's whole process group and reap it. On unix that is
/// `kill(-pid, SIGKILL)`; elsewhere, best-effort kill of the child.
fn kill_group(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid = child.id() as i32;
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
    #[cfg(not(unix))]
    let _ = child.kill();
    let _ = child.wait();
}

fn captures(ctx: &Ctx, max: usize) -> Result<(capture::Capture, capture::Capture), Value> {
    let create = || -> Result<_, String> {
        let dir = super::tool_artifacts::directory(ctx.ledger_path())?;
        Ok((
            capture::Capture::new(&dir, max.min(65_536), "stdout-")?,
            capture::Capture::new(&dir, max.min(65_536), "stderr-")?,
        ))
    };
    create().map_err(|e| {
        json!({"status": "error", "error": {
            "code": "tool.capture_setup", "message": e, "blame": "environment",
            "retryable": false, "transient": false,
        }})
    })
}

impl Component for ShellTools {
    /// On reopen, settle any background job whose completion wake never came:
    /// the waiter thread died with the process, and its orphaned child cannot
    /// be re-waited (a foreign pid has no exit code for us). Re-running would
    /// redo a side effect, so we do not — we emit a wake that tells the agent
    /// the job was cut off (outcome unknown). It fires no PROACTIVE wake, so a
    /// restart costs no model call; the settle rides the next turn. Idempotent:
    /// any wake already caused by the start (a real finish OR a prior settle)
    /// means the job is resolved and is left alone.
    fn restore(&mut self, ctx: &mut Ctx) {
        if self.settings.unattended && !self.prompted {
            ctx.set_prompt(Some(UNATTENDED_GUIDANCE.to_string()));
        }
        let restored = match recovery::recover(ctx.log()) {
            Ok(restored) => restored,
            Err(error) => {
                ctx.fail("restore background commands", error.to_string(), &[]);
                return;
            }
        };
        if let Some(reason) = restored.cold_reason {
            eprintln!("slow recovery for background commands: {reason}");
        }
        for recovery::Job {
            started: started_id,
            left,
            job,
            pid,
            command,
        } in restored.jobs
        {
            if left {
                let id = job.as_str().unwrap_or("job");
                let body = json!({"job": job, "command": command});
                let source = format!("background:{id}");
                let what = format!("Background command {id}");
                let note = restored.branch.note(&source, &what, body, &started_id);
                if let Some(note) = note {
                    ctx.emit("wake", note);
                }
                continue;
            }
            ctx.emit(
                "wake",
                EventDraft::new(
                    ce::WAKE,
                    &[started_id.as_str()],
                    json!({
                        "source": format!("background:{}", job.as_str().unwrap_or("job")),
                        "summary": "background command cut off by restart; outcome unknown",
                        "body": {
                            "job": job,
                            "interrupted": "restart",
                            "pid": pid,
                            "command": command,
                        },
                    }),
                ),
            );
        }
    }

    fn handle(&mut self, port: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        if port != "execute" {
            // Nothing left to do: the waiting commands find both an interrupt
            // and a request to move in the ledger. In a process of its own the
            // shell sees no ledger, and the interrupt's wire is what reaches it.
            return;
        }
        let tool = event.payload["tool"].as_str().unwrap_or("");
        if tool != "Run" {
            if self.settings.exclusive {
                let mut payload = json!({"status": "error", "error": {
                    "code": "tool.unknown",
                    "message": format!("unknown tool: {tool}"),
                    "blame": "request",
                    "retryable": false,
                    "transient": false,
                }});
                payload["call"] = event.payload["call"].clone();
                ctx.emit(
                    "outcome",
                    EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[&event.id], payload),
                );
            }
            return; // fan-out convention: silence on foreign tools
        }
        let command = event.payload["arguments"]["command"].as_str().unwrap_or("");
        // A directory is a parameter, not something to splice into the command
        // string: `cd x && ...` hides the destination inside an opaque blob,
        // while this lands on the ledger as its own field.
        let background = event.payload["arguments"]["background"]
            .as_bool()
            .unwrap_or(false);
        let directory = match self.ready(event, background) {
            Ok(directory) => directory,
            Err(mut refusal) => {
                refusal["call"] = event.payload["call"].clone();
                ctx.emit(
                    "outcome",
                    EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[&event.id], refusal),
                );
                return;
            }
        };
        let request = RunRequest {
            command,
            directory: &directory,
            cwd: &directory.to_string_lossy(),
            call: event.payload["call"].clone(),
            started_id: &event.id,
            seq: event.seq,
            background,
        };
        if let Some(mut payload) = withdrawn(event, ctx).or_else(|| self.run(&request, ctx)) {
            payload["call"] = request.call;
            ctx.emit(
                "outcome",
                EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[&event.id], payload),
            );
        }
    }
}
