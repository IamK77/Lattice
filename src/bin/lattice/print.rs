//! `lattice -p`: one task, one turn, one answer, with nobody watching.
//!
//! Standard output has the result and nothing else. Whoever started the run
//! goes by the exit code: 0 for a finished answer, 1 for a turn that did not end
//! well, 2 for one that never began, 128 and more for a signal.

#[path = "print/args.rs"]
mod args;
#[path = "print/compaction.rs"]
mod compaction;
#[path = "print/input.rs"]
mod input;
#[path = "print/output.rs"]
mod output;
#[path = "print/pipes.rs"]
mod pipes;
#[path = "print/signals.rs"]
mod signals;
#[path = "print/veil.rs"]
mod veil;
#[path = "print/watch.rs"]
mod watch;

use std::ffi::OsString;
use std::io::IsTerminal;
use std::num::NonZeroUsize;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use lattice::preset::{self, PresetConfig};
use lattice::{
    core_events as ce, EventDraft, EventEnvelope, Kernel, KernelError, KernelOptions, LogReader,
};
use lattice_core::{DriverEnd, DriverError, DriverEvent, StreamDriver, TurnEnd, TurnOutcome};
use serde_json::json;

use crate::startup::{self, LedgerSelection};
use output::{Outcome, Output, Report};
use pipes::{one_line, Pipe};
use veil::Veil;
use watch::Watch;

pub(super) use args::meant;

/// How long a signal may go unnoticed.
const TICK: Duration = Duration::from_millis(100);

/// A ledger has one writer, and says so with an error about a resource.
const IN_USE: &str = "this conversation is open in another Lattice";

/// How a turn went: the outcome, the answer, and what was wrong.
type Ending = (Outcome, Option<String>, Option<String>);

/// Longest piece of somebody else's error on standard error.
const PROBLEM: usize = 1000;

/// Returns the exit code.
pub(super) fn run(args: Vec<OsString>) -> i32 {
    let notes = Pipe::to(std::io::stderr());
    let code = match prepare(args, &notes) {
        Ok(prepared) => go(prepared, &notes),
        Err(problem) => {
            note(&notes, &problem);
            2
        }
    };
    notes.leave();
    code
}

/// A note for the person or the log, on standard error.
fn note(notes: &Pipe, text: &str) {
    notes.say(format!("lattice: {text}\n"));
}

fn go(prepared: Prepared, notes: &Pipe) -> i32 {
    let Prepared {
        kernel,
        ledger,
        task,
        format,
        cfg,
        rounds,
        open_rounds,
    } = prepared;
    let offered = kernel.tool_decls();
    let offered = offered.iter().filter_map(|tool| tool["name"].as_str());
    let offered = offered.map(str::to_string).collect();
    let mut secrets = lattice::models::key_values(&cfg.key_env);
    // What the ledger takes for a key; a short word would be found everywhere
    secrets.retain(|secret| secret.len() >= 12);
    let driver = StreamDriver::spawn(kernel);
    let mut follow = Follow {
        news: driver.subscribe(),
        after: driver.reader().snapshot_end(),
        driver: &driver,
        watch: Watch::new(usage_fields(&cfg), offered),
        output: Output::new(format, Pipe::to(std::io::stdout())),
        notes,
        veil: Veil::new(secrets),
        rounds,
        open_rounds,
        lapsed: None,
    };
    let (mut outcome, text, mut problem) = follow.turn(task);
    // Commands and components are wound down here
    drop(driver.stop());
    follow.rest();
    if let Some(signal) = signals::received().filter(|_| outcome != Outcome::Completed) {
        outcome = Outcome::Stopped(signal);
        problem = Some(format!("stopped by signal {signal}"));
    }
    if let Some(problem) = &problem {
        note(notes, &one_line(problem, PROBLEM));
    }
    let path = ledger.path();
    let report = Report {
        outcome,
        text,
        problem,
        conversation: path
            .file_stem()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
        ledger: path.display().to_string(),
        model: follow.watch.model.take().unwrap_or(cfg.model),
        usage: follow.watch.usage(),
        denied: std::mem::take(&mut follow.watch.denied),
    };
    // Only a listing of conversations is behind this; the ledger is complete
    if let Err(error) = lattice::ledgers::note(&startup::home(), path) {
        let text = format!("cannot add this conversation to the index: {error}");
        note(notes, &text);
    }
    if follow.output.finish(&report) {
        return outcome.exit_code();
    }
    note(notes, "nobody read the result to its end");
    signals::received().map_or(1, |signal| 128 + signal)
}

struct Prepared {
    kernel: Kernel,
    ledger: LedgerSelection,
    task: String,
    format: args::Format,
    cfg: PresetConfig,
    /// After this many rounds of tool calls the model has to answer
    rounds: Option<usize>,
    /// Rounds of a turn that was cut off, which the loop goes on counting
    open_rounds: usize,
}

/// Everything that can go wrong before the turn begins.
fn prepare(args: Vec<OsString>, notes: &Pipe) -> Result<Prepared, String> {
    let mut args =
        args::parse(args).map_err(|problem| format!("{problem}\nSee lattice --help."))?;
    if std::env::var_os("HOME").is_none_or(|home| home.is_empty()) {
        return Err("HOME is not set, so there is no place to record this run".into());
    }
    if std::env::var_os("LATTICE_ASSEMBLY").is_some_and(|path| !path.is_empty()) {
        return Err(
            "-p works with the standard assembly only, and LATTICE_ASSEMBLY selects another".into(),
        );
    }
    let failed = |what: &str, error: std::io::Error| format!("{what}: {error}");
    let root = std::env::current_dir()
        .and_then(|directory| directory.canonicalize())
        .map_err(|error| failed("cannot use the working directory", error))?;
    // Rules, skills and the choice of a conversation go by the directory this
    // was started in. Two different ones would be told to the model as one.
    if let Some(workspace) = std::env::var_os("LATTICE_WORKSPACE").filter(|path| !path.is_empty()) {
        if std::path::Path::new(&workspace).canonicalize().ok() != Some(root.clone()) {
            return Err(
                "-p works in the directory it is started in, and LATTICE_WORKSPACE names another. \
                 Change to that directory and unset the variable"
                    .into(),
            );
        }
    }
    let root = root
        .to_str()
        .ok_or("the path of the working directory is not valid UTF-8")?;
    let stdin = std::io::stdin();
    let piped = match stdin.is_terminal() {
        true => None,
        false => Some(input::read(stdin, || {
            note(
                notes,
                "waiting for standard input to end. If the task does not need it, start this \
                 with </dev/null",
            );
        })?),
    };
    let task = input::task(args.task, piped)?;

    let cfg = PresetConfig::from_env();
    for problem in &cfg.catalog_problems {
        note(notes, &format!("warning: {problem}"));
    }
    if let Some(problem) = startup::missing_key(&cfg) {
        return Err(problem);
    }

    let home = startup::home();
    let ledger = startup::scripted_ledger(&home, args.from).map_err(|error| error.to_string())?;
    let rounds = args.run.max_tool_rounds.map(NonZeroUsize::get);
    let mut open = 0;
    if let (Some(most), LedgerSelection::Resume(path)) = (&mut args.run.max_tool_rounds, &ledger) {
        // The loop goes on counting where a stopped run left off
        open = open_rounds(path).map_err(|error| match error.kind() {
            std::io::ErrorKind::WouldBlock => IN_USE.to_string(),
            _ => failed("cannot open the conversation", error),
        })?;
        *most = most.saturating_add(open);
    }
    // From here on a signal is answered by winding down
    signals::listen();
    let kernel = start(&cfg, root, &args.run, &ledger)?;
    Ok(Prepared {
        kernel,
        ledger,
        task,
        format: args.format,
        cfg,
        rounds,
        open_rounds: open,
    })
}

/// How many rounds of tool calls the last turn of a conversation has, if it was
/// cut off.
fn open_rounds(ledger: &std::path::Path) -> std::io::Result<usize> {
    let stream = lattice::EventLog::stream_of(ledger).unwrap_or_default();
    let log = lattice::EventLog::open(Vec::new(), stream, Some(ledger.to_path_buf()))?;
    let mut answers = std::collections::HashSet::new();
    log.reader().scan_back_headers(|header, _| {
        if header.source == "loop" && !header.has_purpose {
            match header.event_type.as_str() {
                ce::TURN_COMPLETED => return Ok(Some(())),
                // All calls of one round come from the same answer of the model
                ce::TOOL_EXEC_STARTED => answers.extend(header.causes.first().cloned()),
                _ => {}
            }
        }
        Ok(None)
    })?;
    Ok(answers.len())
}

fn start(
    cfg: &PresetConfig,
    root: &str,
    run: &preset::Unattended,
    ledger: &LedgerSelection,
) -> Result<Kernel, String> {
    let (registry, mut factories, assembly) = preset::unattended_assembly(cfg, root, run)?;
    let path = ledger.path().to_path_buf();
    let options = KernelOptions {
        stream: match ledger {
            LedgerSelection::Fresh(_) => None,
            LedgerSelection::Resume(path) => lattice::EventLog::stream_of(path),
        },
        log_file: Some(path),
        stream_note: Some(json!({
            "host": startup::SCRIPTED,
            "model": cfg.model,
            "adapter": cfg.adapter,
            "cwd": std::env::current_dir()
                .map(|directory| directory.display().to_string())
                .unwrap_or_default(),
            "workspace": root,
        })),
        child_env_deny: lattice::models::key_env_names(&cfg.key_env),
        redact: lattice::models::key_values(&cfg.key_env),
        ..KernelOptions::default()
    };
    let start = match ledger {
        LedgerSelection::Fresh(_) => Kernel::create_new,
        LedgerSelection::Resume(_) => Kernel::start,
    };
    start(&assembly, &registry, &mut factories, options).map_err(|error| match &error {
        KernelError::Io(io) if io.kind() == std::io::ErrorKind::WouldBlock => IN_USE.into(),
        _ => format!("cannot start: {error}"),
    })
}

fn usage_fields(cfg: &PresetConfig) -> serde_json::Map<String, serde_json::Value> {
    let fields = json!(preset::running_entry(cfg).usage_fields());
    fields.as_object().cloned().unwrap_or_default()
}

struct Follow<'a> {
    driver: &'a StreamDriver,
    news: Receiver<DriverEvent>,
    /// Turns up to this event are not ours
    after: u64,
    watch: Watch,
    output: Output,
    notes: &'a Pipe,
    veil: Veil,
    rounds: Option<usize>,
    open_rounds: usize,
    /// Why the attempt of this run to compact came to nothing
    lapsed: Option<String>,
}

impl Follow<'_> {
    /// Give the stream the task and wait until its turn is over.
    fn turn(&mut self, task: String) -> Ending {
        // What failed while the stream was opened was recorded before anybody
        // could listen
        if let Some(problem) = self.broken_from_the_start() {
            return (Outcome::Broken, None, Some(problem));
        }
        let message = EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": task}));
        let blocked = match self.blocked() {
            Ok(blocked) => blocked,
            Err(error) => return unreadable(error),
        };
        // The task waits for the attempt. The gate says what comes of it:
        // without a summary it turns the task away, unless there is room for it
        // in the context window of this run.
        let mut waiting = None;
        let started = if blocked {
            let text = "this conversation is almost too long for the model, and compacting it \
                        failed. Trying that once more";
            note(self.notes, text);
            waiting = Some((compaction::Attempt::default(), message));
            self.driver.inject("ui", "answer", compaction::request())
        } else {
            self.driver.inject("ui", "user", message)
        };
        if let Err(error) = started {
            return over(error);
        }
        loop {
            // Asking costs a look at the ledger, so only when there may be news
            let ask = match self.news.recv_timeout(TICK) {
                Ok(DriverEvent::Appended(event)) => {
                    if let Some(problem) = self.see(&event) {
                        return (Outcome::Broken, None, Some(problem));
                    }
                    if let Some((attempt, _)) = &mut waiting {
                        match attempt.is_over(&self.driver.reader(), &event) {
                            Err(error) => return unreadable(error),
                            Ok(false) => {}
                            Ok(true) => {
                                let (attempt, message) = waiting.take().expect("the task waits");
                                self.lapsed = attempt.lapsed;
                                if let Err(error) = self.driver.inject("ui", "user", message) {
                                    return over(error);
                                }
                            }
                        }
                    }
                    matches!(
                        event.event_type.as_str(),
                        ce::TURN_COMPLETED | ce::ERROR | ce::COMPONENT_CRASHED
                    )
                }
                Ok(DriverEvent::Notice {
                    source, payload, ..
                }) => {
                    self.notice(&source, &payload);
                    false
                }
                Ok(_) | Err(RecvTimeoutError::Disconnected) => true,
                Err(RecvTimeoutError::Timeout) => false,
            };
            if let Some(signal) = signals::received() {
                self.driver.request_stop();
                return (Outcome::Stopped(signal), None, None);
            }
            if self.output.gone() {
                let problem = "nobody reads the output any more";
                return (Outcome::Broken, None, Some(problem.into()));
            }
            // The loop has ruled out tools by now. A model can still call one,
            // and would be answered.
            if self.rounds.is_some_and(|most| self.watch.rounds > most) {
                let problem = "the model went on calling tools after the last round allowed";
                return (Outcome::Incomplete, None, Some(problem.into()));
            }
            if !ask {
                continue;
            }
            match self.driver.wait_turn(self.after, Duration::ZERO) {
                Ok(turn) => match self.ours(&turn) {
                    Ok(true) => return ending(self.driver, turn, self.lapsed.as_deref()),
                    // Work left over from before this run, or a wake
                    Ok(false) => {
                        self.after = turn.event.seq;
                        // With it the loop's count began anew, but not its
                        // limit, which allowed for the rounds of that turn
                        let open = std::mem::take(&mut self.open_rounds);
                        self.rounds = self.rounds.map(|most| most + open);
                    }
                    Err(error) => return unreadable(error),
                },
                Err(DriverError::TimedOut) => {}
                Err(error) => return over(error),
            }
        }
    }

    fn ours(&self, turn: &TurnEnd) -> std::io::Result<bool> {
        match &self.watch.task {
            Some(task) => watch::follows(&self.driver.reader(), &turn.event, task),
            None => Ok(false),
        }
    }

    fn blocked(&self) -> std::io::Result<bool> {
        let reader = self.driver.reader();
        if !compaction::blocks(&reader)? {
            return Ok(false);
        }
        let early = since_opened(&reader)?;
        Ok(!early.iter().any(compaction::gate_is_gone))
    }

    fn broken_from_the_start(&mut self) -> Option<String> {
        match since_opened(&self.driver.reader()) {
            Ok(early) => early.iter().find_map(|event| self.watch.observe(event)),
            Err(error) => Some(format!("cannot read the ledger: {error}")),
        }
    }

    fn see(&mut self, event: &EventEnvelope) -> Option<String> {
        if event.event_type == ce::MODEL_CALL_COMPLETED {
            self.output.delta(&self.veil.rest());
        }
        self.output.event(event);
        let known = self.watch.denied.len();
        let problem = self.watch.observe(event);
        for denied in &self.watch.denied[known..] {
            // Not what it was about: a refused command may hold what the model
            // has read, and this goes to a log
            let (tool, kind) = (&denied["tool"], &denied["kind"]);
            let text = format!("refused a call to {tool} ({kind})").replace('"', "");
            note(self.notes, &text);
        }
        problem
    }

    fn notice(&mut self, source: &str, payload: &serde_json::Value) {
        // Nothing of the summaries, which nobody asked for
        if payload.get("purpose").is_some() {
            return;
        }
        if let Some(text) = payload["note"].as_str() {
            note(self.notes, &one_line(text, PROBLEM));
        }
        // No thinking
        let written = source == preset::MAIN_MODEL && payload.get("phase").is_none();
        if let Some(chunk) = payload["chunk"].as_str().filter(|_| written) {
            self.output.delta(&self.veil.pass(chunk));
        }
    }

    /// What was recorded between the end of the turn and that of the stream.
    fn rest(&mut self) {
        while let Ok(news) = self.news.try_recv() {
            if let DriverEvent::Appended(event) = news {
                self.see(&event);
            }
        }
    }
}

fn unreadable(error: std::io::Error) -> Ending {
    let problem = format!("cannot read the ledger: {error}");
    (Outcome::Broken, None, Some(problem))
}

fn over(error: DriverError) -> Ending {
    let outcome = match &error {
        DriverError::Ended(DriverEnd::LedgerFailed(_)) => Outcome::LedgerFailed,
        _ => Outcome::Broken,
    };
    (outcome, None, Some(error.to_string()))
}

/// The failures recorded since this ledger was last opened, the last one first.
fn since_opened(reader: &LogReader) -> std::io::Result<Vec<EventEnvelope>> {
    let mut failures = Vec::new();
    let types = [
        ce::ERROR,
        ce::COMPONENT_CRASHED,
        ce::STREAM_OPENED,
        ce::STREAM_RESUMED,
    ];
    reader.scan_back_types(&types, |event, _| {
        let opened = [ce::STREAM_OPENED, ce::STREAM_RESUMED].contains(&event.event_type.as_str());
        if !opened {
            failures.push(event.clone());
        }
        Ok(opened.then_some(()))
    })?;
    Ok(failures)
}

/// `lapsed` says why an attempt to compact came to nothing, if this run made one.
fn ending(driver: &StreamDriver, turn: TurnEnd, lapsed: Option<&str>) -> Ending {
    let reply = turn.reply.map(|reply| reply.payload).unwrap_or_default();
    let text = reply["text"].as_str().map(str::to_string);
    let reader = driver.reader();
    let causes: Vec<_> = turn
        .event
        .causes
        .iter()
        .filter_map(|cause| reader.get(cause).ok().flatten())
        .collect();
    let stopped = causes
        .iter()
        .find(|cause| cause.event_type == ce::MODEL_CALL_COMPLETED)
        .and_then(|answer| answer.payload["stopReason"].as_str());
    let message = || {
        let error = &reply["error"];
        let said = error["message"].as_str().or(error.as_str());
        let why = causes.iter().find_map(|cause| cause.reason.clone());
        said.map(str::to_string).or(why)
    };
    match turn.outcome {
        TurnOutcome::Completed => match unfinished(stopped, text.as_deref()) {
            None => (Outcome::Completed, text, None),
            problem => (Outcome::Incomplete, text, problem),
        },
        TurnOutcome::Unanswered => {
            let late = causes.iter().find_map(|cause| out_of_time(&reader, cause));
            let compaction = || {
                causes
                    .iter()
                    .find_map(|cause| compaction::problem(&reader, cause, lapsed))
            };
            let problem = late
                .or_else(compaction)
                .or_else(message)
                .unwrap_or_else(|| "the model call got no answer".into());
            // Told to stop, a model may still hand over how far it got
            let part = causes
                .iter()
                .filter(|cause| cause.event_type == ce::MODEL_CALL_COMPLETED)
                .find_map(|answer| answer.payload["text"].as_str())
                .filter(|text| !text.is_empty());
            (Outcome::Unanswered, part.map(str::to_string), Some(problem))
        }
        // An interrupt and a missing finish tool have no place in this
        // assembly; whatever they were, there is no answer
        _ => {
            let problem = message().unwrap_or_else(|| "the model call failed".into());
            (Outcome::Failed, text, Some(problem))
        }
    }
}

/// Who took too long, if that is how a call to the model ended: with an answer
/// that was cut off, or with none.
fn out_of_time(reader: &LogReader, ending: &EventEnvelope) -> Option<String> {
    let answered = ending.event_type == ce::MODEL_CALL_COMPLETED;
    let late = match answered {
        true => reader.ran_out_of_time(ending).ok()?,
        false => ending.event_type == ce::INTERRUPTED && ending.payload["by"] == "deadline",
    };
    if !late {
        return None;
    }
    let told = reader.scan_back_types(&[ce::DEADLINE_EXCEEDED], |told, _| {
        let same_call = told.causes.iter().any(|call| ending.causes.contains(call));
        let same = !answered || told.payload["component"] == ending.source.as_str();
        Ok((same_call && same).then(|| told.payload.clone()))
    });
    let told = told.ok().flatten().unwrap_or_default();
    let limit = match told["timeoutMs"].as_u64() {
        Some(limit) => format!("within {:?}", Duration::from_millis(limit)),
        None => "in time".to_string(),
    };
    Some(match told["component"].as_str() {
        Some(other) if other != preset::MAIN_MODEL => {
            format!("the component `{other}` did not finish {limit}")
        }
        _ => format!("the model did not answer {limit}"),
    })
}

/// Why an answer is not a finished one, going by what the provider says about
/// its end. Only the words that are known to mean "finished" count: a stream
/// that breaks off says nothing, and there are many words for being cut off.
fn unfinished(stopped: Option<&str>, text: Option<&str>) -> Option<String> {
    let problem = match stopped {
        Some("stop" | "end_turn" | "stop_sequence") => {
            let empty = text.is_none_or(|text| text.trim().is_empty());
            return empty.then(|| "the model ended without an answer".to_string());
        }
        Some("length" | "max_tokens") => "it reached the limit of what the model may write".into(),
        Some(other) => format!("the provider ended it with {other:?}"),
        None => "the provider did not say that it was finished".into(),
    };
    Some(format!("the answer may be incomplete: {problem}"))
}

#[cfg(test)]
#[path = "print/tests.rs"]
mod tests;
