//! `lattice skill`: install skills. A person sees all of what a skill tells the
//! model, and what else is in it, and says yes to it at a terminal.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use lattice::components::skill_library;
use lattice::skills::{
    self, Candidate, Differences, FileRecords, Installed, Origin, Place, Reach, Sought,
};
use lattice::view::printable;
use lattice::CancellationToken;

use crate::terminal::{self, barred, quoted, Terminal};

#[cfg(test)]
#[path = "skill_commands/tests.rs"]
mod tests;

const USAGE: &str = "\
usage: lattice skill add SOURCE [--path FOLDER] [--ref NAME] [--project]
       lattice skill list
       lattice skill update NAME
       lattice skill remove NAME

SOURCE is a folder on this machine, or the https:// address of a Git repository.
add shows what is in a skill and installs it for all projects if you agree.
--path names the folder of the skill in the source, --ref a branch, a tag or a
commit. With --project, a copy goes into this project and belongs to it.
update gets a skill again from where it is from, and shows what is different.";

#[derive(Debug, PartialEq)]
enum Task {
    Add(Wanted),
    List,
    Update(String),
    Remove(String),
    Help,
}

#[derive(Debug, Default, PartialEq)]
struct Wanted {
    source: String,
    path: Option<String>,
    reference: Option<String>,
    project: bool,
}

/// Returns the exit code: 0 done, 1 not done, 2 not understood.
pub(super) fn run(args: Vec<OsString>) -> i32 {
    let task = match parse(args) {
        Ok(task) => task,
        Err(problem) => {
            eprintln!("lattice skill: {problem}\n\n{USAGE}");
            return 2;
        }
    };
    let place = Place(crate::startup::home().join(".lattice"));
    let done = match task {
        Task::Add(wanted) => add(&place, &wanted),
        Task::List => list(&place),
        Task::Update(name) => update(&place, &name),
        Task::Remove(name) => remove(&place, &name),
        Task::Help => {
            println!("{USAGE}");
            Ok(())
        }
    };
    match done {
        Ok(()) => 0,
        Err(problem) => {
            eprintln!("lattice skill: {problem}");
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
        ("list", []) => Ok(Task::List),
        ("update", [name]) if !name.starts_with('-') => Ok(Task::Update(name.clone())),
        ("remove", [name]) if !name.starts_with('-') => Ok(Task::Remove(name.clone())),
        ("--help" | "-h" | "help", _) => Ok(Task::Help),
        ("update" | "remove", []) => Err(format!("{what} needs the name of a skill")),
        ("list" | "update" | "remove", _) => Err(format!("{what:?} does not take that")),
        _ => Err(format!("unknown command {what:?}")),
    }
}

fn parse_add(args: &[String]) -> Result<Task, String> {
    let mut wanted = Wanted::default();
    let mut source = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let (option, given) = match arg.split_once('=') {
            Some((option, value)) if option.starts_with("--") => (option, Some(value)),
            _ => (arg.as_str(), None),
        };
        let mut value = || {
            let next = given.map(str::to_owned).or_else(|| args.next().cloned());
            next.ok_or_else(|| format!("{option} needs a value"))
        };
        let twice = match option {
            "--path" => wanted.path.replace(value()?).is_some(),
            "--ref" => wanted.reference.replace(value()?).is_some(),
            "--project" if given.is_none() => std::mem::replace(&mut wanted.project, true),
            option if option.starts_with('-') => return Err(format!("unknown option {option}")),
            word => {
                if source.replace(word.to_owned()).is_some() {
                    return Err("give one source".into());
                }
                false
            }
        };
        if twice {
            return Err(format!("{option} can only be given once"));
        }
    }
    wanted.source = source.ok_or("add needs a source")?;
    Ok(Task::Add(wanted))
}

const TRUST: &str = "The model will do what it says, with everything that Lattice may do. \
                     Install only what you trust.";

fn add(place: &Place, wanted: &Wanted) -> Result<(), String> {
    // Before anything is fetched, so that nobody waits for nothing
    let mut terminal = Terminal::open()?;
    let library = match wanted.project {
        true => skill_library::project_library()?,
        false => {
            let library = place.skills();
            std::fs::create_dir_all(&library)
                .map_err(|error| format!("cannot create {}: {error}", library.display()))?;
            library
        }
    };
    let path = wanted.path.as_deref();
    let reference = wanted.reference.as_deref();
    let found = seek(&mut terminal, &library, &wanted.source, path, reference)?;
    let found = match found {
        Sought::One(found) => found,
        Sought::Several { folders, more } => return Err(several(&folders, more)),
    };
    // Only until the answer. Then the folder gets its place, and Ctrl-C would
    // take away what is there.
    let waits = terminal::clears(found.room());
    let name = found.name.clone();
    if library.join(&name).symlink_metadata().is_ok() {
        let instead = match (
            wanted.project,
            skills::installed(place)?.contains_key(&name),
        ) {
            (false, true) => format!("Use `lattice skill update {name}`, or remove it first"),
            _ => format!("Remove {} first", library.join(&name).display()),
        };
        return Err(format!("there is a skill {name} already. {instead}"));
    }
    let hidden = match wanted.project {
        true => Vec::new(),
        false => hidden_by(&name),
    };
    let mut text = shown(&found, &hidden, terminal.width());
    if wanted.project && skills_of(place, &name) {
        text += &format!("\nYour own skill {name} comes first, so this copy is not used by you.\n");
    }
    terminal.say(&text)?;
    let question = match wanted.project {
        true => "Copy it into this project?",
        false => "Install it for all of your projects?",
    };
    let agreed = terminal.agrees(question)?;
    drop(waits);
    if !agreed {
        return Err("nothing was installed".into());
    }
    if wanted.project {
        skills::hand_over(*found)?;
        let folder = library.join(&name);
        return terminal.say(&format!("Copied to {}.\n", folder.display()));
    }
    let uses = match (found.starts.model, found.starts.person) {
        (true, true) => format!("The model uses it when a task fits, and you can type /{name}."),
        (true, false) => "The model uses it when a task fits.".to_string(),
        (false, true) => format!("Type /{name} to use it. The model does not use it by itself."),
        (false, false) => "It says that neither you nor the model may start it.".to_string(),
    };
    skills::install(place, *found)?;
    terminal.say(&format!("Installed {name}. {uses} {REOPEN}\n"))
}

const REOPEN: &str = "Conversations that are open now may have to be opened again.";

/// Whether the person has a skill of this name for all of their projects.
fn skills_of(place: &Place, name: &str) -> bool {
    place.skills().join(name).join("SKILL.md").is_file()
}

fn update(place: &Place, name: &str) -> Result<(), String> {
    let records = skills::installed(place)?;
    let Some(before) = records.get(name) else {
        return Err(not_installed(place, name));
    };
    let mut terminal = Terminal::open()?;
    let Origin {
        source,
        path,
        reference,
        ..
    } = &before.origin;
    let folder = place.skills().join(name);
    std::fs::create_dir_all(place.skills())
        .map_err(|error| format!("cannot create {}: {error}", place.skills().display()))?;
    let found = seek(
        &mut terminal,
        &place.skills(),
        source,
        path.as_deref(),
        reference.as_deref(),
    )?;
    let Sought::One(found) = found else {
        return Err(
            "the source has several skills by now. Remove this one and add it again".into(),
        );
    };
    let waits = terminal::clears(found.room());
    if found.name != name {
        return Err(format!(
            "the skill there has another name by now, {}. Remove this one and add that",
            found.name
        ));
    }
    let different = Differences::between(&before.files, &found.installed().files);
    let local = Local::of(before, folder);
    if different.is_empty() && local.is_none() {
        return terminal.say(&format!("{name} is as it is at its source.\n"));
    }
    // What was agreed to is known only by its fingerprint. If it is not on the
    // disk any more, there is nothing to compare with, and all of it is shown.
    let old = std::fs::read(place.skills().join(name).join("SKILL.md")).ok();
    let old = old.filter(|old| {
        let agreed = before.files.get("SKILL.md");
        agreed.is_some_and(|agreed| agreed.is_of(old))
    });
    let old = old.and_then(|old| String::from_utf8(old).ok());
    let width = terminal.width();
    terminal.say(&changes(
        before,
        &found,
        &different,
        &local,
        old.as_deref(),
        width,
    ))?;
    let agreed = terminal.agrees("Put this in its place?")?;
    drop(waits);
    if !agreed {
        return Err("nothing was changed".into());
    }
    skills::replace(place, *found)?;
    terminal.say(&format!("Updated {name}.\n"))
}

fn remove(place: &Place, name: &str) -> Result<(), String> {
    let records = skills::installed(place)?;
    let Some(record) = records.get(name) else {
        return Err(not_installed(place, name));
    };
    let mut terminal = Terminal::open()?;
    let folder = place.skills().join(name);
    let mut text = format!("\nThe skill {name}, from {}\n", from(&record.origin));
    let there = printable(&folder.display().to_string());
    text += &match folder.is_dir() {
        true => format!("  in {there}\n"),
        false => format!("  Its folder {there} is not there any more\n"),
    };
    text += &Local::of(record, folder).told();
    terminal.say(&text)?;
    if !terminal.agrees("Remove it?")? {
        return Err("nothing was removed".into());
    }
    skills::remove(place, name)?;
    terminal.say(&format!("Removed {name}.\n"))
}

/// What was done to an installed skill on this machine, which goes with it.
enum Local {
    None,
    Changes(PathBuf, Differences, FileRecords),
    /// Its folder is not there.
    Gone,
    /// Or why nobody can tell
    Unknown(String),
}

impl Local {
    fn of(installed: &Installed, folder: PathBuf) -> Self {
        if !folder.is_dir() {
            return Self::Gone;
        }
        match skills::fingerprints(&folder) {
            Ok(now) => match Differences::between(&installed.files, &now) {
                none if none.is_empty() => Self::None,
                changes => Self::Changes(folder, changes, installed.files.clone()),
            },
            Err(why) => Self::Unknown(why),
        }
    }

    fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    fn told(&self) -> String {
        match self {
            Self::None | Self::Gone => String::new(),
            Self::Changes(folder, changes, before) => {
                let is_script = |name: &str| {
                    let was = before.get(name);
                    skills::is_script(folder, name)
                        || was.is_some_and(|was| skills::was_script(name, was))
                };
                let told = told(changes, &is_script);
                format!("\nIt was changed on this machine since, which is lost:\n{told}")
            }
            Self::Unknown(why) => format!(
                "\nWhat was changed in it on this machine cannot be told: {}.\nAll that is in \
                 its folder is lost.\n",
                printable(why)
            ),
        }
    }
}

fn told(different: &Differences, is_script: &dyn Fn(&str) -> bool) -> String {
    let mut text = String::new();
    for (what, names) in [
        ("changed", &different.changed),
        ("new", &different.new),
        ("gone", &different.gone),
    ] {
        if names.is_empty() {
            continue;
        }
        let names = names.iter().map(|name| (is_script(name), name));
        let mut names: Vec<_> = names.collect();
        // Of more than can be named, those that run come first
        if names.len() > NAMED {
            names.sort_by_key(|(script, _)| !script);
        }
        let shown = names.iter().take(NAMED).map(|(script, name)| match script {
            true => format!("{} (a script)", quoted(name)),
            false => quoted(name),
        });
        let shown: Vec<_> = shown.collect();
        let rest = names.get(NAMED..).unwrap_or_default();
        text += &format!(
            "  {what}: {}{}\n",
            shown.join(", "),
            more(rest, |rest| rest.0)
        );
    }
    text
}

/// How many are not named, and how many of them run.
fn more<T>(rest: &[T], is_script: impl Fn(&T) -> bool) -> String {
    let scripts = rest.iter().filter(|one| is_script(one)).count();
    match rest.len() {
        0 => String::new(),
        n => format!(" and {n} more, {scripts} of them scripts"),
    }
}

/// So many files are named. The rest are counted: a long list would push what
/// has to be read off the screen.
const NAMED: usize = 30;

fn not_installed(place: &Place, name: &str) -> String {
    let shown = printable(name);
    let folder = place.skills().join(name);
    match skill_library::is_skill_name(name) && folder.is_dir() {
        true => format!(
            "{shown} is yours, and was not installed with this command. Its folder is {}",
            folder.display()
        ),
        false => format!("no skill {shown} was installed. See `lattice skill list`"),
    }
}

fn list(place: &Place) -> Result<(), String> {
    let listed = skill_library::list(place)?;
    if listed.is_empty() {
        println!("No skills. Install one with: lattice skill add SOURCE");
    }
    for skill in listed {
        let from = match &skill.origin {
            Some(origin) => format!("installed from {}", from(origin)),
            None if skill.yours => "yours".to_string(),
            None => format!("of this project, in {}", printable(&skill.library)),
        };
        let mut line = format!("{}: {from}", printable(&skill.name));
        if let Some(problem) = &skill.problem {
            line += &format!(". Not used: {}", printable(problem));
        }
        if let Some(by) = &skill.hidden_by {
            line += &format!(". Hidden by the one in {}", printable(by));
        }
        println!("{}", line.replace('\n', " "));
    }
    Ok(())
}

fn seek(
    terminal: &mut Terminal,
    library: &Path,
    source: &str,
    path: Option<&str>,
    reference: Option<&str>,
) -> Result<Sought, String> {
    let cancel = CancellationToken::new();
    terminal.say(&format!("Getting {}\n", quoted(source)))?;
    let _interruptible = terminal::interrupts(&cancel);
    let cancelled = || cancel.is_cancelled();
    skills::seek(
        library,
        source,
        path,
        reference,
        Reach::Anywhere,
        &cancelled,
    )
    .map_err(|problem| printable(&problem))
}

fn several(folders: &[String], more: bool) -> String {
    let folders: Vec<_> = folders
        .iter()
        .map(|folder| format!("  --path {}", quoted(folder)))
        .collect();
    let more = if more {
        "\n  and more, which are not listed"
    } else {
        ""
    };
    format!(
        "it has several skills. Choose one of them:\n{}{more}",
        folders.join("\n")
    )
}

/// The folders of this project with a skill of the name, which a skill of the
/// person's own comes before.
fn hidden_by(name: &str) -> Vec<String> {
    let there = skill_library::default_dirs().into_iter();
    there
        .map(|library| format!("{}/{name}", library.trim_start_matches("./")))
        .filter(|folder| Path::new(folder).join("SKILL.md").is_file())
        .collect()
}

fn from(origin: &Origin) -> String {
    let mut text = quoted(&origin.source);
    if let Some(path) = &origin.path {
        text += &format!(", folder {}", quoted(path));
    }
    if let Some(reference) = &origin.reference {
        text += &format!(", {}", quoted(reference));
    }
    if let Some(commit) = &origin.commit {
        text += &format!(", commit {commit}");
    }
    text
}

/// All that there is to know before the answer. What the skill says stands
/// behind a bar, so that none of it can pass for ours, and before our own
/// words, so that it cannot push them off the screen.
fn shown(found: &Candidate, hidden: &[String], width: usize) -> String {
    let mut text = format!(
        "\nThe skill {}, from {}\n\n",
        found.name,
        from(&found.origin)
    );
    text += &barred(&printable(found.text.trim_end()), width);
    text += &files(found, width);
    if !hidden.is_empty() {
        text += &format!(
            "\nIt comes before the one of this project in {}.\n",
            hidden.join(", ")
        );
    }
    text += &format!("\n{TRUST}\n");
    text
}

fn files(found: &Candidate, width: usize) -> String {
    let mut text = String::new();
    let mut others: Vec<_> = found
        .files
        .iter()
        .filter(|file| file.path != "SKILL.md")
        .collect();
    if !others.is_empty() {
        let folder = found.folder().display().to_string();
        text += &format!(
            "\nOther files, which you can look at now in {}:\n",
            printable(&folder)
        );
        // Of more than can be named, those that run come first
        if others.len() > NAMED {
            others.sort_by_key(|file| !file.script);
        }
        for file in others.iter().take(NAMED) {
            let kind = if file.script { ", a script" } else { "" };
            let name = printable(&file.path).replace('\n', r"\u{a}");
            text += &barred(&format!("{name}  {}{kind}", size(file.bytes)), width);
        }
        let rest = others.get(NAMED..).unwrap_or_default();
        if !rest.is_empty() {
            text += &format!(" {}\n", more(rest, |file| file.script));
        }
    }
    if let Some(what) = &found.left_out {
        text += &format!("\nNot complete: {}\n", printable(what));
    }
    if !found.unsupported.is_empty() {
        text += "\nLattice does not support these parts of it:\n";
        for what in found.unsupported.iter().take(NAMED) {
            text += &barred(what, width);
        }
        if let Some(rest @ 1..) = found.unsupported.len().checked_sub(NAMED) {
            text += &format!("  and {rest} more\n");
        }
    }
    text
}

fn size(bytes: u64) -> String {
    match bytes {
        0..=1023 => format!("{bytes} bytes"),
        _ => format!("{} KB", bytes.div_ceil(1024)),
    }
}

/// What an update changes. `old` is the text that was agreed to, if it is still
/// there: then its lines are compared, and otherwise the new one is shown whole.
fn changes(
    before: &Installed,
    found: &Candidate,
    different: &Differences,
    local: &Local,
    old: Option<&str>,
    width: usize,
) -> String {
    let mut text = format!("\nThe skill {}\n", found.name);
    text += &format!("  now:  {}\n", from(&before.origin));
    text += &format!("  then: {}\n", from(&found.origin));
    text += &local.told();
    if !different.is_empty() {
        text += "\nDifferent at the source:\n";
        let is_script = |name: &str| {
            let was = before.files.get(name);
            let mut now = found.files.iter();
            now.any(|file| file.path == name && file.script)
                || was.is_some_and(|was| skills::was_script(name, was))
        };
        text += &told(different, &is_script);
    }
    match old {
        Some(old) if old == found.text => text += "\nWhat it tells the model stays the same.\n",
        Some(old) => {
            text += "\nWhat it tells the model, with the lines that change:\n\n";
            let lines = lattice::edit_diff::unified(old, &found.text);
            text += &barred(&printable(lines.trim_end()), width);
        }
        None => {
            text += "\nWhat it tells the model:\n\n";
            text += &barred(&printable(found.text.trim_end()), width);
        }
    }
    text += &files(found, width);
    text += &format!("\n{TRUST}\n");
    text
}
