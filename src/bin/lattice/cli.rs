//! Interpret process arguments without opening a session or executing commands.
//! Individual command implementations still own their command-specific options.

use std::{ffi::OsString, io, path::PathBuf};

/// Which ledger this launch should write to. Choosing which conversation to
/// continue belongs to the frontend; the runtime receives an ordinary path and
/// performs its existing recovery, regardless of how that path was chosen.
#[derive(Debug, PartialEq, Eq)]
pub enum Resume {
    /// A new one, named for now — the default.
    Fresh,
    /// The most recent one that holds a conversation.
    Latest,
    /// One named outright (a file name, with or without the suffix).
    Named(String),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Command {
    Tui(Resume),
    /// One task without a terminal; its options are its own to read
    Print(Vec<OsString>),
    /// Servers of the person's own; its arguments are its own to read
    Mcp(Vec<OsString>),
    /// Skills of the person's own; the same
    Skill(Vec<OsString>),
    Recover(Vec<String>),
    Migrate(PathBuf),
    Verify(PathBuf),
    Serve,
    Component(Option<String>),
    Prompt,
    Assembly,
    Compact(Vec<String>),
    Index,
    Export(Vec<String>),
    Tidy,
    DebugFrame(Vec<String>),
    DebugTui(Vec<String>),
    Version,
    Help,
    Unknown(String),
}

pub(super) fn parse(
    mode: Option<String>,
    tail: impl Iterator<Item = OsString>,
) -> io::Result<Command> {
    let tail: Vec<OsString> = tail.collect();
    let all: Vec<OsString> = mode
        .iter()
        .map(OsString::from)
        .chain(tail.clone())
        .collect();
    if crate::print::meant(&all) {
        return Ok(Command::Print(all));
    }
    let mut tail = tail.into_iter();
    Ok(match mode.as_deref() {
        None => Command::Tui(Resume::Fresh),
        Some("-c" | "--continue") => Command::Tui(Resume::Latest),
        Some("--resume") => Command::Tui(match tail.next() {
            Some(name) => Resume::Named(text(name)),
            None => Resume::Latest,
        }),
        Some("--recover") => Command::Recover(tail.map(text).collect()),
        Some("--migrate-ledger") => Command::Migrate(one_path(
            tail,
            "usage: lattice --migrate-ledger OFFLINE_LEGACY.jsonl",
        )?),
        Some("--verify-ledger") => Command::Verify(one_path(
            tail,
            "usage: lattice --verify-ledger SEGMENTED_LEDGER_DIRECTORY",
        )?),
        Some("mcp") => Command::Mcp(tail.collect()),
        Some("skill") => Command::Skill(tail.collect()),
        Some("serve") => Command::Serve,
        Some("component") => Command::Component(tail.next().map(text)),
        Some("prompt") => Command::Prompt,
        Some("assembly") => Command::Assembly,
        Some("compact") => Command::Compact(tail.map(text).collect()),
        Some("index") => Command::Index,
        Some("export") => Command::Export(tail.map(text).collect()),
        Some("tidy") => Command::Tidy,
        Some("debug-frame") => Command::DebugFrame(tail.map(text).collect()),
        Some("debug-tui") => Command::DebugTui(tail.map(text).collect()),
        Some("--version" | "-V" | "version") => Command::Version,
        Some("--help" | "-h" | "help") => Command::Help,
        Some(other) => Command::Unknown(other.to_string()),
    })
}

fn text(value: OsString) -> String {
    // Preserve env::args' strict conversion for consumed textual arguments;
    // maintenance paths deliberately use the original platform bytes instead.
    value.into_string().unwrap()
}

fn one_path(tail: impl Iterator<Item = OsString>, usage: &str) -> io::Result<PathBuf> {
    let mut args: Vec<_> = tail.collect();
    if args.len() != 1 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, usage));
    }
    Ok(args.remove(0).into())
}

pub(super) fn print_help() {
    eprintln!(
        "lattice — a composable, auditable agent runtime\n\n\
         USAGE:\n  \
         lattice          run the in-process terminal UI (default)\n  \
         lattice -c       continue the most recent conversation in the current project\n  \
         lattice --resume [name]\n                   continue a named one in the current project (see ~/.lattice/ledgers/)\n  \
         lattice -p \"TASK\"  do one task without a terminal, print the answer, and exit\n                   \
         Reads and searches the working directory, and nothing more unless allowed.\n                   \
         Text piped to standard input is added to the task, or is the task.\n    \
           --allow write            change files here, except in .git\n    \
           --allow network          fetch public pages and search the web\n    \
           --allow 'run:cargo test' run commands that begin with these words (repeatable)\n    \
           --allow run              run any command: everything your account can do\n    \
           --allow tool:NAME        call this tool of an MCP server\n    \
           --output text|json|events  the answer, one JSON object, or JSON lines as it runs\n    \
           --resume NAME, -c        go on with a conversation, or with the last one of -p here\n    \
           --max-tool-rounds N      answer after N rounds of tool calls\n    \
           --ignore-project         leave out the project's rules and skills, not your own\n                   \
         Without TASK, -p comes last. Write -p=\"$TEXT\" for a text from somewhere else.\n                   \
         Exit code: 0 answered, 1 no complete answer, 2 not started, 130/143 stopped.\n  \
         lattice mcp add NAME -- COMMAND [ARGUMENT]...\n                   \
         use the tools of an MCP server; you confirm them first\n  \
         lattice mcp check [NAME] | list | remove NAME\n                   \
         look at the servers' tools again, list the servers, or take one out\n  \
         lattice skill add SOURCE [--path FOLDER] [--ref NAME] [--project]\n                   \
         install a skill from a folder or a Git repository; you see it first\n  \
         lattice skill list | update NAME | remove NAME\n                   \
         list the skills, get one again from its source, or take one out\n  \
         lattice --recover PATH [--offset BYTES] [--bytes COUNT]\n                   \
         inspect a bounded raw window without credentials, assembly, or writes\n  \
         lattice --migrate-ledger OFFLINE_LEGACY.jsonl\n                   copy to a segmented ledger, retaining original files (requires lsof)\n  \
         lattice --verify-ledger DIRECTORY\n                   verify all segmented ledger source without writes\n  \
         lattice serve    run headless as a daemon on a Unix socket\n  \
         lattice assembly print the selected complete baseline (excludes installs)\n                   \
         LATTICE_ASSEMBLY selects a baseline file; invalid files fail startup.\n  \
         lattice compact [ledger.jsonl…]\n                   \
         move each ledger's documents out beside it (no argument: every\n                   \
         conversation there is). Idempotent; also migrates older records.\n  \
         lattice --version\n                   \
         vX.Y.Z (release) or vX.Y.Z-dev[+g<commit>] (development)\n  \
         lattice index    rebuild ~/.lattice/ledgers/index.jsonl from the ledgers\n  \
         lattice tidy     apply the `ledger` policy in preferences.json\n                   \
         (compactAfterDays / archiveAfterDays / deleteAfterDays; off by default)\n  \
         lattice export <ledger.jsonl> [out.jsonl]\n                   \
         one self-sufficient file, documents folded back in\n  \
         lattice component <name>\n                   \
         run a builtin component as a separate process (bridge child)\n  \
         lattice debug-frame <ledger.jsonl> [--width W --height H --at N]\n                   \
         replay a ledger and print one rendered frame as JSON\n  \
         lattice debug-tui [--width W --height H --json --brain replies.json] [script]\n                   \
         drive the real UI headlessly from a script of actions and print frames\n\n\
         ENV:\n  \
         LATTICE_ADAPTER=anthropic   use the Anthropic wire format (default: openai)\n  \
         LATTICE_MODEL, LATTICE_BASE_URL, LATTICE_API_KEY_ENV\n  \
         LATTICE_THINKING=high|max|off  main-model thinking (saved preference or high;\n                              \
         empty = send no thinking parameter at all)\n  \
         LATTICE_PASS_KEYS=NAMES     model or search key variables that commands may see\n  \
         LATTICE_SCRIPTED=1          keyless deterministic run (any value enables; unset to disable)\n                              \
         a path ending in .json is read as the model's script\n  \
         prompt                      print the system prompt and tool list, then exit\n  \
         LATTICE_WORKSPACE=DIR       workspace for bundled tools; not an OS sandbox\n                              \
         (default: tools work from where you started lattice)"
    );
}

#[cfg(test)]
#[path = "cli/tests.rs"]
mod tests;
