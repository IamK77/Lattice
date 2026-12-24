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

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::Url;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::http::{is_here, Address};
use super::secrets::Secrets;
use super::setup::tells_a_key;
use super::{Endpoint, Era};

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
    pub reach: Reach,
    /// Tools that do not ask, by the server's own names. `*` may end a name.
    pub allow: Vec<String>,
    /// For one call
    pub timeout: Duration,
}

impl Server {
    /// Reads one entry. The error is for the person who wrote it.
    pub fn read(entry: &Value) -> Result<Self, String> {
        let kind = entry.get("type").and_then(Value::as_str);
        let remote = match kind {
            Some("http" | "streamable-http") => true,
            None => entry.get("command").is_none() && entry.get("url").is_some(),
            Some("stdio") => false,
            Some("sse") => {
                return Err(
                    "the transport `sse` is deprecated, and Lattice does not have it".into(),
                )
            }
            Some(other) => return Err(format!("its type {other:?} is not known")),
        };
        let (reach, allow, timeout) = match remote {
            true => {
                let written: WrittenRemote = read(entry, "url")?;
                let remote = Remote {
                    url: written.url,
                    headers: written.headers,
                };
                remote.check()?;
                (
                    Reach::Remote(remote),
                    written.allow,
                    written.timeout_seconds,
                )
            }
            false => {
                let written: Written = read(entry, "command")?;
                let launch = Launch {
                    command: written.command,
                    args: written.args,
                    env: written.env,
                    cwd: written.cwd,
                };
                launch.check()?;
                (Reach::Local(launch), written.allow, written.timeout_seconds)
            }
        };
        for name in &allow {
            let rest = name.strip_suffix('*').unwrap_or(name);
            if name.is_empty() || rest.contains('*') {
                return Err(format!(
                    "`allow`: {name:?} is not a tool's name; `*` can only end one"
                ));
            }
        }
        let timeout = timeout.map_or(TIMEOUT, Duration::from_secs);
        if timeout.is_zero() || timeout > LONGEST_TIMEOUT {
            let most = LONGEST_TIMEOUT.as_secs();
            return Err(format!(
                "`timeoutSeconds`: it has to be between 1 and {most}"
            ));
        }
        Ok(Self {
            reach,
            allow,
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

/// The same for a server over HTTP.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WrittenRemote {
    #[serde(rename = "type")]
    _type: Option<String>,
    url: String,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    allow: Vec<String>,
    #[serde(default, rename = "disabled")]
    _disabled: bool,
    timeout_seconds: Option<u64>,
}

/// `needed` is the one field that has to be there.
fn read<T: DeserializeOwned>(entry: &Value, needed: &str) -> Result<T, String> {
    T::deserialize(entry).map_err(|error| {
        // Serde names only a field it does not know. So look for the one
        // without which the rest is right.
        let there = entry.get(needed).filter(|field| field.is_string());
        let fields = entry.as_object().into_iter().flatten();
        let wrong = fields.into_iter().find(|(name, value)| {
            let alone = json!({needed: there.unwrap_or(&json!("x")), *name: value});
            T::deserialize(&alone).is_err()
        });
        match wrong {
            Some((name, _)) => format!("`{name}`: {error}"),
            None => error.to_string(),
        }
    })
}

/// Where a server is, as it was written: `${NAME}` is not filled in. What was
/// confirmed is this, so that another program or address is another server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Reach {
    /// A program on this machine
    Local(Launch),
    /// Somewhere else, over HTTP
    Remote(Remote),
}

impl Reach {
    pub fn fingerprint(&self) -> String {
        super::tools::fingerprint_of(&json!(self))
    }

    /// Ready to connect, with what the variables held. That must not get into a
    /// record. The error names a variable that is not set, or one that holds a
    /// key of Lattice's own.
    pub(crate) fn fill(&self, files: &Files, server: &str) -> Result<(Endpoint, Secrets), String> {
        let mut secrets = BTreeSet::new();
        let endpoint = match self {
            Self::Local(launch) => launch.fill(files, server, &mut secrets)?,
            Self::Remote(remote) => Endpoint::Remote(remote.fill(&mut secrets)?),
        };
        Ok((endpoint, Secrets::new(secrets.into_iter().collect())))
    }

    /// Whether the variables it names are there and may be used, without
    /// touching the disk.
    fn variables(&self) -> Result<(), String> {
        let texts: Vec<&String> = match self {
            Self::Local(launch) => {
                let texts = launch.args.iter().chain(launch.env.values());
                texts.chain([&launch.command]).chain(&launch.cwd).collect()
            }
            Self::Remote(remote) => remote.headers.values().collect(),
        };
        for text in texts {
            variables::fill(text, &mut BTreeSet::new())?;
        }
        Ok(())
    }
}

impl From<Launch> for Reach {
    fn from(launch: Launch) -> Self {
        Self::Local(launch)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Remote {
    pub url: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

/// What the connection itself has to say in these, and nobody else.
const TAKEN: [&str; 9] = [
    "accept",
    "connection",
    "content-length",
    "content-type",
    "expect",
    "host",
    "te",
    "transfer-encoding",
    "upgrade",
];

impl Remote {
    fn address(&self) -> Result<Url, String> {
        if self.url.contains("${") {
            return Err(
                "`url`: a variable has no place in it. Put a key into `headers`, and write the \
                 rest out"
                    .into(),
            );
        }
        // A browser forgives much, and then goes somewhere else than it seems
        let odd = |c: char| !matches!(c, '!'..='~') || c == '\\';
        if self.url.contains(odd) {
            return Err(
                "`url`: only the letters, digits and signs of ASCII have a place in it, without \
                 spaces and `\\`. A name in other letters begins with xn-- there"
                    .into(),
            );
        }
        let url = Url::parse(&self.url).map_err(|error| format!("`url`: {error}"))?;
        let after = self.url.split_once("://").map_or("", |(_, after)| after);
        let written = after.split(['/', '?', '#']).next().unwrap_or_default();
        let meant = url.host_str().unwrap_or_default();
        match url.scheme() {
            "https" => {}
            "http" if is_here(&url) => {}
            _ => {
                return Err(
                    "`url`: it has to begin with https://. Only a server on this machine can do \
                     with http://"
                        .into(),
                )
            }
        }
        if written.contains('@') || url.fragment().is_some() {
            return Err("`url`: a name, a password or a `#` has no place in it".into());
        }
        let (host, port) = written.split_at_checked(meant.len()).unwrap_or(("", ""));
        let known = |c: char| c.is_ascii_alphanumeric() || "-._:[]".contains(c);
        let whole = port.is_empty() || port.starts_with(':');
        if !written.chars().all(known) {
            return Err(format!(
                "`url`: {written:?} is not how the name of a host is written"
            ));
        }
        if !host.eq_ignore_ascii_case(meant) || !whole {
            return Err(format!("`url`: write {meant:?} for the host {written:?}"));
        }
        Ok(url)
    }

    /// Everything that does not depend on the variables.
    fn check(&self) -> Result<(), String> {
        self.address()?;
        let mut seen = BTreeSet::new();
        for (name, value) in &self.headers {
            let wrong = |why: &str| Err(format!("`headers`: {name:?} {why}"));
            let Ok(header) = name.parse::<HeaderName>() else {
                return wrong("is not the name of a header");
            };
            if TAKEN.contains(&header.as_str()) || header.as_str().starts_with("mcp-") {
                return wrong("is for Lattice to set");
            }
            if !seen.insert(header.as_str().to_owned()) {
                return wrong("is there twice");
            }
            variables::names(value).map_err(|error| format!("`headers`: {name}: {error}"))?;
            // Every variable stands for something, which is looked at when it
            // is filled in
            if HeaderValue::from_str(value).is_err() {
                return wrong("has a value that no header can have");
            }
        }
        Ok(())
    }

    fn fill(&self, secrets: &mut BTreeSet<String>) -> Result<Address, String> {
        let mut headers = HeaderMap::new();
        let mut token = false;
        for (name, written) in &self.headers {
            let value = variables::fill(written, secrets)?;
            let filled = !variables::names(written)?.is_empty();
            if let Some((_, key)) = value.trim().split_once(' ').filter(|_| filled) {
                // `Bearer` can be in the variable, and what comes back need not
                // have it
                secrets.insert(key.into());
            }
            token |= filled || tells_a_key(name);
            let value = HeaderValue::from_str(value.trim()).map_err(|_| {
                format!("the header {name} would get a value that no header can have")
            })?;
            headers.insert(
                name.parse::<HeaderName>().map_err(|e| e.to_string())?,
                value,
            );
        }
        let url = self.address()?;
        Ok(Address {
            url,
            headers,
            token,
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

impl Launch {
    fn fill(
        &self,
        files: &Files,
        server: &str,
        secrets: &mut BTreeSet<String>,
    ) -> Result<Endpoint, String> {
        let mut fill = |text: &str| variables::fill(text, secrets);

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
        Ok(Endpoint::Process {
            command,
            environment: environment.into_iter().collect(),
        })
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
        if record.launch != server.reach.fingerprint() {
            return Err(format!(
                "it is reached in another way than the one you confirmed. {ask}"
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
    server.reach.variables()?;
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
