//! What the command line of `lattice -p` says. Nothing is guessed: an option
//! that is unknown, repeated, or half written is an error.

use std::ffi::OsString;
use std::num::NonZeroUsize;

use lattice::components::operation_policy::Invocation;
use lattice::preset::{Commands, Unattended};

use crate::cli::Resume;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Format {
    #[default]
    Text,
    Json,
    Events,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Args {
    /// `None` = the task is what standard input has
    pub task: Option<String>,
    pub format: Format,
    pub from: Resume,
    pub run: Unattended,
}

/// Whether these arguments are for this command. `-c` and `--resume` belong to
/// the terminal too, so with them it takes a `-p` further on.
pub(crate) fn meant(args: &[OsString]) -> bool {
    let name = |arg: &OsString| {
        let arg = arg.to_string_lossy();
        arg.split('=').next().unwrap_or_default().to_string()
    };
    let print = |arg: &OsString| matches!(name(arg).as_str(), "-p" | "--print");
    match args.first() {
        None => false,
        Some(first) => match name(first).as_str() {
            "-p" | "--print" | "--allow" | "--output" | "--max-tool-rounds"
            | "--ignore-project" => true,
            "-c" | "--continue" | "--resume" => args.iter().any(print),
            _ => false,
        },
    }
}

pub(super) fn parse(args: Vec<OsString>) -> Result<Args, String> {
    let mut args = args
        .into_iter()
        .map(|arg| {
            arg.into_string()
                .map_err(|arg| format!("{arg:?} is not valid UTF-8"))
        })
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .peekable();
    let (mut asked, mut task) = (false, None);
    let (mut format, mut from, mut rounds) = (None, None, None);
    let mut run = Unattended::default();
    while let Some(arg) = args.next() {
        // `--name=value`, but `-p=` may be followed by anything at all
        let (name, attached) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with('-') => (name, Some(value.to_string())),
            _ => (arg.as_str(), None),
        };
        let mut value = |what: &str| {
            attached
                .clone()
                .or_else(|| args.next())
                .ok_or_else(|| format!("{name} needs {what}"))
        };
        let once = |already: bool| match already {
            true => Err(format!("{name} is given twice")),
            false => Ok(()),
        };
        match name {
            "-p" | "--print" => {
                once(asked)?;
                asked = true;
                task = attached.clone();
                // An option here could just as well be the task: a script that
                // passes on somebody else's text would let that text decide
                // what is allowed
                if task.is_none() && args.peek().is_some_and(|next| next.starts_with('-')) {
                    return Err(format!(
                        "{:?} comes right after {name}. If it is the task, write {name}=…; if \
                         the task is piped in, put {name} last",
                        args.peek().map(String::as_str).unwrap_or_default()
                    ));
                }
                task = task.or_else(|| args.next());
            }
            "--allow" => allow(
                &mut run,
                &value("`write`, `network`, `run`, `run:<command>` or `tool:<name>`")?,
            )?,
            "--output" => {
                once(format.is_some())?;
                format = Some(match value("`text`, `json` or `events`")?.as_str() {
                    "text" => Format::Text,
                    "json" => Format::Json,
                    "events" => Format::Events,
                    other => {
                        return Err(format!(
                            "--output {other:?} is unknown; there are text, json and events"
                        ))
                    }
                });
            }
            "--resume" => {
                conversation(&from)?;
                from = Some(Resume::Named(value("the name of a conversation")?));
            }
            "-c" | "--continue" if attached.is_none() => {
                conversation(&from)?;
                from = Some(Resume::Latest);
            }
            "--max-tool-rounds" => {
                once(rounds.is_some())?;
                let number = value("a number")?;
                rounds = Some(number.parse::<NonZeroUsize>().map_err(|_| {
                    format!("--max-tool-rounds {number:?} is not a number from 1 on")
                })?);
            }
            "--ignore-project" if attached.is_none() => run.ignore_project = true,
            _ if name.starts_with('-') => return Err(format!("unknown option {arg:?}")),
            _ => {
                return Err(format!(
                    "{arg:?} is left over. A task with spaces needs quotes around it"
                ))
            }
        }
    }
    if !asked {
        return Err("these options belong to -p, which is missing".into());
    }
    run.max_tool_rounds = rounds;
    Ok(Args {
        task,
        format: format.unwrap_or_default(),
        from: from.unwrap_or(Resume::Fresh),
        run,
    })
}

fn conversation(chosen: &Option<Resume>) -> Result<(), String> {
    match chosen {
        Some(_) => Err("choose one conversation: --resume with a name, or -c".into()),
        None => Ok(()),
    }
}

fn allow(run: &mut Unattended, what: &str) -> Result<(), String> {
    match what {
        "write" => run.write = true,
        "network" => run.network = true,
        "run" => run.commands = Commands::Any,
        _ => {
            if let Some(tool) = what.strip_prefix("tool:") {
                // Whether there is such a tool is for the assembly to say
                if !tool.starts_with("mcp__") {
                    return Err(format!(
                        "--allow {what:?}: after `tool:` comes the name of an MCP tool, such as \
                         tool:mcp__github__search_issues"
                    ));
                }
                if !run.tools.iter().any(|known| known == tool) {
                    run.tools.push(tool.to_string());
                }
                return Ok(());
            }
            let Some(command) = what.strip_prefix("run:") else {
                return Err(format!(
                    "--allow {what:?} is unknown; there are write, network, run, run:<command> \
                     and tool:<name>"
                ));
            };
            let parsed = Invocation::parse(command);
            let [words] = parsed.commands.as_slice() else {
                return Err(format!("--allow {what:?}: this is more than one command"));
            };
            if !parsed.decomposed {
                return Err(format!(
                    "--allow {what:?}: after `run:` comes the beginning of one plain command, \
                     such as `run:cargo test`"
                ));
            }
            match &mut run.commands {
                Commands::Any => {}
                Commands::StartingWith(prefixes) => prefixes.push(words.clone()),
                none => *none = Commands::StartingWith(vec![words.clone()]),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "args/tests.rs"]
mod tests;
