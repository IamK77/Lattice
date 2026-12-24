//! `lattice mcp`: set up MCP servers. A person sees what a server is and what
//! its tools say before either is used, and says yes to it at a terminal.

use std::ffi::OsString;
use std::path::PathBuf;

use lattice::mcp::config::{
    self, Confirmed, ConfirmedTool, Files, Launch, Reach, Remote, Server, State,
};
use lattice::mcp::setup::{self, Changes, Look, Said};
use lattice::view::printable;
use lattice::CancellationToken;
use serde_json::{json, Map, Value};

#[path = "mcp_commands/terminal.rs"]
mod terminal;
#[cfg(test)]
#[path = "mcp_commands/tests.rs"]
mod tests;

use terminal::Terminal;

const USAGE: &str = "\
usage: lattice mcp add NAME [--env NAME=VALUE]... [--cwd DIR] -- COMMAND [ARGUMENT]...
       lattice mcp add NAME --url ADDRESS [--header 'NAME: VALUE']...
       lattice mcp check [NAME]
       lattice mcp list
       lattice mcp remove NAME

add asks a server for its tools, shows them, and records those you agree to.
check does it again, for one server or for all, and shows what has changed.
A value can name a variable instead of holding it: --env 'TOKEN=${MY_TOKEN}',
--header 'Authorization: Bearer ${MY_TOKEN}'.
The servers are in ~/.lattice/mcp.json, which you can also edit yourself.";

#[derive(Debug, PartialEq)]
enum Task {
    Add { name: String, entry: Value },
    Check(Option<String>),
    List,
    Remove(String),
    Help,
}

/// Returns the exit code: 0 done, 1 not done, 2 not understood.
pub(super) fn run(args: Vec<OsString>) -> i32 {
    let task = match parse(args) {
        Ok(task) => task,
        Err(problem) => {
            eprintln!("lattice mcp: {problem}\n\n{USAGE}");
            return 2;
        }
    };
    // The catalog says which variables hold keys that no server may have
    let _ = lattice::models::load();
    let files = Files(crate::startup::home().join(".lattice"));
    let done = match task {
        Task::Add { name, entry } => add(&files, &name, &entry),
        Task::Check(name) => check(&files, name),
        Task::List => list(&files),
        Task::Remove(name) => remove(&files, &name),
        Task::Help => {
            println!("{USAGE}");
            Ok(())
        }
    };
    match done {
        Ok(()) => 0,
        Err(problem) => {
            eprintln!("lattice mcp: {problem}");
            1
        }
    }
}

fn parse(args: Vec<OsString>) -> Result<Task, String> {
    let args = args
        .into_iter()
        .map(|arg| {
            arg.into_string()
                .map_err(|arg| format!("{arg:?} is not valid UTF-8"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let Some((what, rest)) = args.split_first() else {
        return Ok(Task::Help);
    };
    match (what.as_str(), rest) {
        ("add", rest) => parse_add(rest),
        ("check", []) => Ok(Task::Check(None)),
        ("check", [name]) if !name.starts_with('-') => Ok(Task::Check(Some(name.clone()))),
        ("list", []) => Ok(Task::List),
        ("remove", [name]) if !name.starts_with('-') => Ok(Task::Remove(name.clone())),
        ("--help" | "-h" | "help", _) => Ok(Task::Help),
        ("check" | "list" | "remove", _) => Err(format!("{what:?} does not take that")),
        _ => Err(format!("unknown command {what:?}")),
    }
}

fn parse_add(args: &[String]) -> Result<Task, String> {
    let mut name = None;
    let mut env = Map::new();
    let mut cwd = None;
    let mut url = None;
    let mut headers = Map::new();
    let mut args = args.iter();
    let mut command = loop {
        let Some(arg) = args.next() else {
            break args;
        };
        let (option, given) = match arg.split_once('=') {
            Some((option, value)) if option.starts_with("--") => (option, Some(value)),
            _ => (arg.as_str(), None),
        };
        let mut value = || {
            let next = given.map(str::to_owned).or_else(|| args.next().cloned());
            next.ok_or_else(|| format!("{option} needs a value"))
        };
        match option {
            "--" => break args,
            "--env" => {
                let value = value()?;
                let Some((name, value)) = value.split_once('=') else {
                    return Err("--env needs NAME=VALUE".into());
                };
                if env.insert(name.into(), value.into()).is_some() {
                    return Err(format!("--env sets {name} twice"));
                }
            }
            "--cwd" => {
                if cwd.replace(value()?).is_some() {
                    return Err("--cwd can only be given once".into());
                }
            }
            "--url" => {
                if url.replace(value()?).is_some() {
                    return Err("--url can only be given once".into());
                }
            }
            "--header" => {
                let value = value()?;
                let Some((name, value)) = value.split_once(':') else {
                    return Err("--header needs 'NAME: VALUE'".into());
                };
                if headers
                    .insert(name.trim().into(), value.trim().into())
                    .is_some()
                {
                    return Err(format!("--header sets {name} twice"));
                }
            }
            option if option.starts_with('-') => return Err(format!("unknown option {option}")),
            word => {
                if name.replace(word.to_owned()).is_some() {
                    return Err("give one name, and the command after `--`".into());
                }
            }
        }
    };
    let name = name.ok_or("the server needs a name")?;
    let program = command.next();
    if let Some(url) = url {
        if program.is_some() || !env.is_empty() || cwd.is_some() {
            return Err("a server with --url has no command, --env or --cwd".into());
        }
        let mut entry = json!({"type": "http", "url": url});
        if !headers.is_empty() {
            entry["headers"] = Value::Object(headers);
        }
        return Ok(Task::Add { name, entry });
    }
    if !headers.is_empty() {
        return Err("--header needs --url".into());
    }
    let program = program.ok_or("the command has to follow after `--`, or an address --url")?;
    let mut entry = json!({"command": program});
    let arguments: Vec<&String> = command.collect();
    if !arguments.is_empty() {
        entry["args"] = json!(arguments);
    }
    if !env.is_empty() {
        entry["env"] = Value::Object(env);
    }
    if let Some(cwd) = cwd {
        entry["cwd"] = json!(cwd);
    }
    Ok(Task::Add { name, entry })
}

const REOPEN: &str = "Conversations that are open now go on without this. Open them again to use \
                      it, and restart `lattice serve` if it runs.";

fn add(files: &Files, name: &str, entry: &Value) -> Result<(), String> {
    config::check_name(name)?;
    let server = Server::read(entry)?;
    // Before anything is asked, so that nobody answers for nothing
    let taken = config::load(files)?;
    if taken
        .iter()
        .any(|other| other.name.eq_ignore_ascii_case(name))
    {
        return Err(format!(
            "there is a server {name:?} already. Remove it first, or run `lattice mcp check {name}`"
        ));
    }
    let mut terminal = Terminal::open()?;
    terminal.say(&way(files, name, &server))?;
    if !terminal.agrees(begin(&server))? {
        return Err("nothing was added".into());
    }
    let look = look(&mut terminal, files, name, &server)?;
    let shown = tools(&server, &look, None, terminal.width());
    terminal.say(&shown)?;
    if look.said.is_empty() {
        return Err("it has no tools that Lattice can use. Nothing was added".into());
    }
    if !terminal.agrees(&agreement(&server, &look.confirmed))? {
        return Err("nothing was added".into());
    }
    config::add(files, name, entry, &look.confirmed)?;
    terminal.say(&format!("Added {name}. {REOPEN}\n"))
}

fn check(files: &Files, only: Option<String>) -> Result<(), String> {
    let entries = config::load(files)?;
    let chosen: Vec<_> = entries
        .iter()
        .filter(|entry| only.as_ref().is_none_or(|name| entry.name == *name))
        .collect();
    if let (Some(name), []) = (&only, &chosen[..]) {
        return Err(format!("there is no server {name:?}"));
    }
    if chosen.is_empty() {
        println!("{NONE}");
        return Ok(());
    }
    let mut terminal = Terminal::open()?;
    let mut failed = Vec::new();
    for entry in chosen {
        let name = &entry.name;
        if let Err(problem) = check_one(&mut terminal, files, name) {
            terminal.say(&format!("{}: {problem}\n", printable(name)))?;
            failed.push(printable(name));
        }
    }
    match failed.is_empty() {
        true => Ok(()),
        false => Err(format!("not in order: {}", failed.join(", "))),
    }
}

fn check_one(terminal: &mut Terminal, files: &Files, name: &str) -> Result<(), String> {
    let Some(server) = config::server(files, name)? else {
        return terminal.say(&format!("{name}: it is disabled in mcp.json\n"));
    };
    let before = config::confirmed(files, name)?;
    let same_launch = before
        .as_ref()
        .is_some_and(|(launch, _)| *launch == server.reach.fingerprint());
    terminal.say(&way(files, name, &server))?;
    if !same_launch {
        let why = match before {
            Some(_) => "This is not the way to it that you confirmed before.",
            None => "You have not confirmed this server yet.",
        };
        terminal.say(&format!("{why}\n"))?;
        if !terminal.agrees(begin(&server))? {
            return Err("nothing was changed".into());
        }
    }
    let look = look(terminal, files, name, &server)?;
    let before = before.map(|(_, confirmed)| confirmed);
    let changes = before
        .as_ref()
        .map(|before| Changes::between(before, &look.confirmed));
    let as_before = before.as_ref().is_some_and(|before| {
        changes.as_ref().is_some_and(Changes::is_empty) && before.era == look.confirmed.era
    });
    if as_before && same_launch {
        let count = tools_in_words(look.said.len());
        return terminal.say(&format!("{name}: {count}, as you confirmed\n"));
    }
    let compared = before.as_ref().zip(changes.as_ref());
    let shown = tools(&server, &look, compared, terminal.width());
    terminal.say(&shown)?;
    if look.said.is_empty() {
        return Err("it has no tools that Lattice can use. Nothing was changed".into());
    }
    if !terminal.agrees(&agreement(&server, &look.confirmed))? {
        return Err("nothing was changed".into());
    }
    config::confirm(files, name, &server.reach, &look.confirmed)?;
    terminal.say(&format!("Recorded for {name}. {REOPEN}\n"))
}

const NONE: &str = "No MCP servers. Add one with: lattice mcp add NAME -- COMMAND";

fn list(files: &Files) -> Result<(), String> {
    let entries = config::load(files)?;
    if entries.is_empty() {
        println!("{NONE}");
    }
    for entry in entries {
        let name = printable(&entry.name);
        match entry.state {
            State::Ready { server, confirmed } => {
                let free = setup::without_asking(&server, &confirmed).len();
                let count = tools_in_words(confirmed.tools.len());
                println!("{name}: {count}, {free} without asking");
            }
            State::Off(reason) => println!("{name}: off, {}", printable(&reason)),
            State::Disabled => println!("{name}: off, it is disabled in mcp.json"),
        }
    }
    Ok(())
}

fn remove(files: &Files, name: &str) -> Result<(), String> {
    if !config::remove(files, name)? {
        return Err(format!("there is no server {name:?}"));
    }
    println!(
        "Removed {}. Conversations that are open now keep it until you open them again.",
        printable(name)
    );
    if let Ok(()) = config::check_name(name) {
        let directory = files.directory(name);
        if directory.exists() {
            println!("What it stored in {} is left.", directory.display());
        }
    }
    Ok(())
}

fn look(
    terminal: &mut Terminal,
    files: &Files,
    name: &str,
    server: &Server,
) -> Result<Look, String> {
    let cancel = CancellationToken::new();
    terminal.say(match server.reach {
        Reach::Local(_) => "Starting it. The first time can take a while.\n",
        Reach::Remote(_) => "Connecting.\n",
    })?;
    let _interruptible = terminal::interrupts(&cancel);
    setup::look(files, name, &server.reach, &cancel).or_else(|problem| {
        // Much of it can be the server's own words
        let problem = barred(&problem, terminal.width());
        terminal.say(&format!("\nThis went wrong:\n{problem}"))?;
        Err("the server cannot be used, and nothing was changed".into())
    })
}

/// The first question. Nothing runs and nothing is sent before it.
fn begin(server: &Server) -> &'static str {
    match server.reach {
        Reach::Local(_) => "Start it now and ask it for its tools?",
        Reach::Remote(_) => "Connect to it now and ask it for its tools?",
    }
}

/// All of the way to a server, as it was written.
fn way(files: &Files, name: &str, server: &Server) -> String {
    let mut text = match &server.reach {
        Reach::Local(launch) => program(files, name, launch),
        Reach::Remote(remote) => address(name, remote),
    };
    for place in setup::keys_written_out(&server.reach) {
        text += &format!(
            "Warning: {place} looks like a key written out, which mcp.json then holds. Put it \
             into a variable and write ${{NAME}} here.\n"
        );
    }
    text
}

fn address(name: &str, remote: &Remote) -> String {
    let mut text = format!("\nMCP server {name}\n\n  {}\n", quoted(&remote.url));
    for (name, value) in &remote.headers {
        text += &format!("  with the header {}: {}\n", printable(name), quoted(value));
    }
    text += "\nIt belongs to whoever runs it. They get everything that the model sends it, and \
             the headers with every call.\n";
    text
}

fn program(files: &Files, name: &str, launch: &Launch) -> String {
    let words = [&launch.command].into_iter().chain(&launch.args);
    let command: Vec<String> = words.map(|word| quoted(word)).collect();
    let mut text = format!("\nMCP server {name}\n\n  {}\n", command.join(" "));
    for (name, value) in &launch.env {
        text += &format!("  with {}={}\n", printable(name), quoted(value));
    }
    let directory = match &launch.cwd {
        Some(cwd) => PathBuf::from(cwd),
        None => files.directory(name),
    };
    text += &format!("  in {}\n\n", printable(&directory.display().to_string()));
    text += "It is an ordinary program. Whenever it runs, it can read and change everything your \
             account can.\n";
    text
}

/// One word as a shell would need it, so that its ends can be seen.
fn quoted(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_./:-=+@%,".contains(c);
    match !word.is_empty() && word.chars().all(plain) {
        true => word.into(),
        false => {
            // In one line, so that no part of it looks like one of ours
            let word = printable(&word.replace('\'', r"'\''")).replace('\n', r"\u{a}");
            format!("'{word}'")
        }
    }
}

/// Everything the server says about itself and its tools. Its own text stands
/// behind a bar, so that none of it can pass for ours. Outside of it, a tool
/// has the name that Lattice gives it, which is made of known letters.
fn tools(
    server: &Server,
    look: &Look,
    before: Option<(&Confirmed, &Changes)>,
    width: usize,
) -> String {
    let (before, changes) = before.unzip();
    let about = &look.about;
    let mut text = "\nIt says about itself, which the model does not get to read:\n".to_owned();
    let name = about.name.as_deref().unwrap_or("(none)");
    text += &barred(&format!("name: {name}"), width);
    text += &barred(&format!("protocol: {}", about.protocol), width);
    if let Some(says) = &about.instructions {
        text += &barred(says, width);
    }
    let free = setup::without_asking(server, &look.confirmed);
    let mark = |name: &str| -> Vec<&str> {
        let is = |names: Option<&Vec<String>>| {
            names.is_some_and(|names| names.iter().any(|other| other == name))
        };
        let mut marks = Vec::new();
        if is(changes.map(|changes| &changes.new)) {
            marks.push("NEW");
        }
        if is(changes.map(|changes| &changes.changed)) {
            marks.push("CHANGED");
        }
        if free.contains(&name) {
            marks.push("RUNS WITHOUT ASKING");
        }
        marks
    };
    text += &format!("\n{}:\n", tools_in_words(look.said.len()));
    for (said, tool) in look.said.iter().zip(&look.confirmed.tools) {
        text += &format!("\n  {}", tool.offered_as);
        for mark in mark(&tool.offered_as) {
            text += &format!("  [{mark}]");
        }
        text += "\n";
        if tool.said_to_be_read_only {
            text += "    It says that this only reads. Lattice does not rely on that.\n";
        }
        text += &one(said, width);
        let old = before.and_then(|before| before.tools.iter().find(|old| old.name == tool.name));
        text += &old.map(|old| earlier(old, tool, width)).unwrap_or_default();
    }
    if !look.left_out.is_empty() {
        text += "\nLeft out, because Lattice cannot offer them:\n";
        for left in &look.left_out {
            let name: String = left.name.chars().take(200).collect();
            text += &barred(&format!("{name}: {}", left.reason), width);
        }
    }
    if let Some(changes) = changes {
        for (what, names) in [
            ("New", &changes.new),
            ("Changed since you confirmed them", &changes.changed),
            ("Gone", &changes.gone),
        ] {
            if !names.is_empty() {
                text += &format!("\n{what}: {}\n", names.join(", "));
            }
        }
    }
    if !free.is_empty() {
        text += &format!(
            "\n`allow` in mcp.json lets these run without asking: {}\n",
            free.join(", ")
        );
    }
    let useless = server.allow.iter().filter(|name| {
        let alone = Server {
            allow: vec![(*name).clone()],
            ..server.clone()
        };
        setup::without_asking(&alone, &look.confirmed).is_empty()
    });
    for name in useless {
        text += &format!("\n`allow` names {name:?}, and there is no such tool.\n");
    }
    text
}

fn one(said: &Said, width: usize) -> String {
    let mut text = barred(&format!("name: {}", said.name), width);
    if let Some(title) = &said.title {
        text += &barred(&format!("title: {title}"), width);
    }
    text += &barred(&said.description, width);
    text += &barred(&format!("parameters: {}", said.parameters), width);
    text
}

/// What was confirmed of a tool, if it is different now. The server's own words
/// were not kept, only what is made of them for the model.
fn earlier(old: &ConfirmedTool, now: &ConfirmedTool, width: usize) -> String {
    if old == now {
        return String::new();
    }
    if old.declaration == now.declaration {
        return "    What the model reads about it is the same as before. Something else that the \
                server says is not.\n"
            .into();
    }
    let description = old.declaration["description"].as_str().unwrap_or_default();
    let parameters = &old.declaration["parameters"];
    let mut text = "    Before, the model read this about it:\n".to_owned();
    text += &barred(&printable(description), width);
    text += &barred(&printable(&format!("parameters: {parameters}")), width);
    text
}

/// The lines are broken here and not by the terminal, which would go on without
/// a bar.
fn barred(text: &str, width: usize) -> String {
    const BAR: &str = "    | ";
    let room = width.saturating_sub(BAR.len() + 1).max(20);
    let mut shown = String::new();
    for line in text.split('\n') {
        shown += BAR;
        let mut used = 0;
        let mut rest = line.chars().peekable();
        while let Some(c) = rest.next() {
            // The selector takes no place, and makes the symbol before it wide
            let columns = match (c, rest.peek()) {
                ('\u{fe0f}', _) => 0,
                (c, Some('\u{fe0f}')) => 1 + lattice::wrap::char_cols(c),
                (c, _) => lattice::wrap::char_cols(c),
            };
            if used + columns > room {
                shown.push('\n');
                shown += BAR;
                used = 0;
            }
            shown.push(c);
            used += columns;
        }
        shown.push('\n');
    }
    shown
}

fn agreement(server: &Server, confirmed: &Confirmed) -> String {
    let free = setup::without_asking(server, confirmed).len();
    let count = confirmed.tools.len();
    let asks = match free {
        0 => "Every call asks you first.".into(),
        free if free == count => "NO call asks you first.".into(),
        free => format!("Calls ask you first, except to the {free} marked."),
    };
    format!("{asks} Let the model use {}?", tools_in_words(count))
}

fn tools_in_words(count: usize) -> String {
    match count {
        1 => "1 tool".into(),
        count => format!("{count} tools"),
    }
}
