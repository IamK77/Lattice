//! The MCP servers a person has set up: `mcp.json`, which they write, and
//! `mcp.lock.json`, which holds what they have confirmed.
//!
//! Both are read when Lattice starts and not again. What is in them decides
//! which programs run and which calls do not ask, so the model's file tools
//! leave them alone.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::Era;

mod files;
#[cfg(test)]
mod tests;
mod variables;

pub use files::{add, confirm, remove};

/// The longest name of a server. With it, a tool's own name still has a hundred
/// characters.
const LONGEST_NAME: usize = 24;

/// How long one call may take when the entry says nothing, and at most. A
/// greater number was probably meant in milliseconds.
const TIMEOUT: Duration = Duration::from_secs(120);
const LONGEST_TIMEOUT: Duration = Duration::from_secs(3_600);

/// The variables every server gets, as in the official SDK for TypeScript.
const PASSED_ON: [&str; 6] = ["HOME", "LOGNAME", "PATH", "SHELL", "TERM", "USER"];

/// The directory the two files are in, `~/.lattice` for a person. A server
/// without a working directory of its own gets `mcp/<name>` in it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Files(pub PathBuf);

impl Files {
    pub fn servers(&self) -> PathBuf {
        self.0.join("mcp.json")
    }

    pub fn record(&self) -> PathBuf {
        self.0.join("mcp.lock.json")
    }

    /// Where a server works that does not say where.
    pub fn directory(&self, server: &str) -> PathBuf {
        self.0.join("mcp").join(server)
    }
}

/// One entry of `mcp.json`.
#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    pub launch: Launch,
    /// Tools that do not ask, by the server's own names. `*` may end a name.
    pub allow: Vec<String>,
    /// For one call
    pub timeout: Duration,
}

impl Server {
    /// Reads one entry. The error is for the person who wrote it.
    pub fn read(entry: &Value) -> Result<Self, String> {
        let kind = entry.get("type").and_then(Value::as_str);
        match kind {
            Some("http" | "streamable-http") => return Err(OVER_HTTP.into()),
            None if entry.get("command").is_none() && entry.get("url").is_some() => {
                return Err(OVER_HTTP.into())
            }
            Some("sse") => {
                return Err(
                    "the transport `sse` is deprecated, and Lattice does not have it".into(),
                )
            }
            Some("stdio") | None => {}
            Some(other) => return Err(format!("its type {other:?} is not known")),
        }
        let written = Written::read(entry)?;
        let launch = Launch {
            command: written.command,
            args: written.args,
            env: written.env,
            cwd: written.cwd,
        };
        launch.check()?;
        for name in &written.allow {
            let rest = name.strip_suffix('*').unwrap_or(name);
            if name.is_empty() || rest.contains('*') {
                return Err(format!(
                    "`allow`: {name:?} is not a tool's name; `*` can only end one"
                ));
            }
        }
        let timeout = written.timeout_seconds.map_or(TIMEOUT, Duration::from_secs);
        if timeout.is_zero() || timeout > LONGEST_TIMEOUT {
            let most = LONGEST_TIMEOUT.as_secs();
            return Err(format!(
                "`timeoutSeconds`: it has to be between 1 and {most}"
            ));
        }
        Ok(Self {
            launch,
            allow: written.allow,
            timeout,
        })
    }

    /// Whether this tool may run without asking, by the server's name for it.
    pub fn allows(&self, tool: &str) -> bool {
        self.allow.iter().any(|name| match name.strip_suffix('*') {
            Some(beginning) => tool.starts_with(beginning),
            None => tool == name,
        })
    }
}

const OVER_HTTP: &str = "Lattice cannot connect to servers over HTTP yet";

/// An entry as it is in the file.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Written {
    #[serde(rename = "type")]
    _type: Option<String>,
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    cwd: Option<String>,
    #[serde(default)]
    allow: Vec<String>,
    #[serde(default, rename = "disabled")]
    _disabled: bool,
    timeout_seconds: Option<u64>,
}

impl Written {
    fn read(entry: &Value) -> Result<Self, String> {
        Self::deserialize(entry).map_err(|error| {
            // Serde names only a field it does not know. So look for the one
            // without which the rest is right.
            let command = entry.get("command").filter(|command| command.is_string());
            let fields = entry.as_object().into_iter().flatten();
            let wrong = fields.into_iter().find(|(name, value)| {
                let alone = json!({"command": command.unwrap_or(&json!("x")), *name: value});
                Self::deserialize(&alone).is_err()
            });
            match wrong {
                Some((name, _)) => format!("`{name}`: {error}"),
                None => error.to_string(),
            }
        })
    }
}

/// How a server is started, as it was written: `${NAME}` is not filled in.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

/// The same with every `${NAME}` filled in, ready to start.
pub struct Filled {
    pub command: Command,
    /// All of the server's environment
    pub environment: Vec<(String, OsString)>,
    /// What the variables held. It must not get into a record.
    pub secrets: Vec<String>,
}

impl Launch {
    /// The error names a variable that is not set, or one that holds a key of
    /// Lattice's own.
    pub fn fill(&self, files: &Files, server: &str) -> Result<Filled, String> {
        let mut secrets = BTreeSet::new();
        let mut fill = |text: &str| variables::fill(text, &mut secrets);

        let directory = match &self.cwd {
            // From where Lattice was started
            Some(cwd) => std::path::absolute(fill(cwd)?).map_err(|error| error.to_string())?,
            None => {
                let own = files.directory(server);
                std::fs::create_dir_all(&own)
                    .map_err(|error| format!("cannot create {}: {error}", own.display()))?;
                own
            }
        };
        let program = fill(&self.command)?;
        // A name is looked up in PATH. A path starts where the server works,
        // as it would in a shell there.
        let mut command = match program.contains('/') {
            true => Command::new(directory.join(program)),
            false => Command::new(program),
        };
        for argument in &self.args {
            command.arg(fill(argument)?);
        }
        command.current_dir(directory);

        let mut environment: BTreeMap<String, OsString> = PASSED_ON
            .iter()
            .filter_map(|name| Some((name.to_string(), std::env::var_os(name)?)))
            .collect();
        for (name, value) in &self.env {
            environment.insert(name.clone(), fill(value)?.into());
        }
        Ok(Filled {
            command,
            environment: environment.into_iter().collect(),
            secrets: secrets.into_iter().collect(),
        })
    }

    /// What was confirmed is this way to start it. Another command, argument,
    /// variable or directory can make another program of it.
    pub fn fingerprint(&self) -> String {
        super::tools::fingerprint_of(&json!(self))
    }

    /// Everything that does not depend on the variables.
    fn check(&self) -> Result<(), String> {
        if self.command.trim().is_empty() {
            return Err("`command`: it is empty".into());
        }
        for (name, value) in &self.env {
            if name.is_empty() || name.contains(['=', '\0']) {
                return Err(format!("`env`: {name:?} cannot be the name of a variable"));
            }
            variables::names(value).map_err(|error| format!("`env`: {name}: {error}"))?;
        }
        let written = [("command", Some(&self.command)), ("cwd", self.cwd.as_ref())];
        for (field, text) in written {
            let Some(text) = text else { continue };
            if text == "~" || text.starts_with("~/") {
                return Err(format!("`{field}`: write ${{HOME}} instead of `~`"));
            }
            variables::names(text).map_err(|error| format!("`{field}`: {error}"))?;
        }
        for argument in &self.args {
            variables::names(argument).map_err(|error| format!("`args`: {error}"))?;
        }
        let texts = self.args.iter().chain(self.env.values());
        let texts = texts.chain([&self.command]).chain(&self.cwd);
        if texts.into_iter().any(|text| text.contains('\0')) {
            return Err("a text in it has a character that no program can be given".into());
        }
        Ok(())
    }

    /// Whether the variables it names are there and may be used, without
    /// touching the disk.
    fn variables(&self) -> Result<(), String> {
        let texts = self.args.iter().chain(self.env.values());
        for text in texts.chain([&self.command]).chain(&self.cwd) {
            variables::fill(text, &mut BTreeSet::new())?;
        }
        Ok(())
    }
}

/// A configured server, and whether its tools can be used.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    pub state: State,
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Ready {
        server: Server,
        confirmed: Confirmed,
    },
    /// Why not, in words for the person
    Off(String),
    /// By the person, who needs no telling
    Disabled,
}

/// What a person has confirmed about a server.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Confirmed {
    pub era: Era,
    pub tools: Vec<ConfirmedTool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConfirmedTool {
    /// The server's name for it
    pub name: String,
    /// `mcp__<server>__<name>`, which no other tool has
    pub offered_as: String,
    /// `name`, `description`, `parameters`, and `effects`, as Lattice's own
    /// tools have them
    pub declaration: Value,
    /// The server calls it read-only. That is its word and decides nothing.
    #[serde(default)]
    pub said_to_be_read_only: bool,
    /// Of everything the server says about it
    pub fingerprint: String,
}

/// Every server in `mcp.json`, by name. Without that file there is none. A
/// mistake in one entry turns off that server; a file that cannot be read is an
/// error, never an empty one.
///
/// The variables that hold Lattice's own keys are known from the model catalog,
/// so that has to be loaded before.
pub fn load(files: &Files) -> Result<Vec<Entry>, String> {
    let written = files::entries(files)?;
    if written.is_empty() {
        return Ok(Vec::new());
    }
    let records = files::records(files)?;
    let state = |name: &str| -> Result<State, String> {
        if is_disabled(&written[name]) {
            return Ok(State::Disabled);
        }
        let server = usable(&written, name)?;
        let ask = format!("Run `lattice mcp check {name}`");
        let Some(record) = records.get(name) else {
            return Err(format!("you have not confirmed its tools yet. {ask}"));
        };
        if record.launch != server.launch.fingerprint() {
            return Err(format!(
                "it is started in another way than the one you confirmed. {ask}"
            ));
        }
        if !record.is_about(name) {
            return Err(format!(
                "its record in mcp.lock.json is not in order. {ask}"
            ));
        }
        let confirmed = record.confirmed.clone();
        Ok(State::Ready { server, confirmed })
    };
    let entries = written.keys().map(|name| Entry {
        name: name.clone(),
        state: state(name).unwrap_or_else(State::Off),
    });
    Ok(entries.collect())
}

/// One server as it is written, whether or not it was confirmed, and none if it
/// is disabled.
pub fn server(files: &Files, name: &str) -> Result<Option<Server>, String> {
    let written = files::entries(files)?;
    let entry = written.get(name).ok_or("it is not in mcp.json")?;
    if is_disabled(entry) {
        return Ok(None);
    }
    usable(&written, name).map(Some)
}

fn is_disabled(entry: &Value) -> bool {
    entry.get("disabled") == Some(&Value::Bool(true))
}

fn usable(written: &BTreeMap<String, Value>, name: &str) -> Result<Server, String> {
    check_name(name)?;
    let same = |other: &&String| other.eq_ignore_ascii_case(name);
    if written.keys().filter(same).count() > 1 {
        return Err("another server has the same name but for its letter case".into());
    }
    let server = Server::read(&written[name])?;
    server.launch.variables()?;
    Ok(server)
}

/// What was confirmed about one server, for whichever way to start it.
pub fn confirmed(files: &Files, name: &str) -> Result<Option<(String, Confirmed)>, String> {
    let record = files::records(files)?.remove(name);
    Ok(record.map(|record| (record.launch, record.confirmed)))
}

/// A server's name becomes part of its tools' names, between `__` and `__`, and
/// no two servers may lead to the same one.
pub fn check_name(name: &str) -> Result<(), String> {
    let known = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    let reason = if name.is_empty() {
        "it is empty"
    } else if name.len() > LONGEST_NAME {
        "it is longer than 24 characters"
    } else if !name.chars().all(known) {
        "it can only have letters, digits, `-` and `_`"
    } else if !name.starts_with(|c: char| c.is_ascii_alphanumeric()) {
        "it has to begin with a letter or a digit"
    } else if name.contains("__") || name.ends_with('_') {
        "it cannot have `__` or end with `_`"
    } else {
        return Ok(());
    };
    Err(format!("{name:?} cannot be a server's name: {reason}"))
}
