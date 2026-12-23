//! Reading and changing the two files.
//!
//! They are changed together, under one lock, and each is replaced in one step.
//! What cannot be read is never replaced.

use std::collections::BTreeMap;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::{Confirmed, Files, Launch};

/// Raised when a field of the record changes its meaning or goes away.
const VERSION: u64 = 1;

/// What was confirmed, and for which way to start the server.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Record {
    pub launch: String,
    #[serde(flatten)]
    pub confirmed: Confirmed,
}

impl Record {
    /// Whether its tools are ones that this server can have. The names decide
    /// what a call is asked about and where it goes.
    pub fn is_about(&self, server: &str) -> bool {
        let prefix = format!("mcp__{server}__");
        let tools = &self.confirmed.tools;
        let mut names: Vec<_> = tools
            .iter()
            .map(|tool| tool.offered_as.to_ascii_lowercase())
            .collect();
        names.sort();
        names.dedup();
        names.len() == tools.len()
            && tools.iter().all(|tool| {
                tool.offered_as.starts_with(&prefix) && tool.declaration["name"] == tool.offered_as
            })
    }
}

/// The servers in `mcp.json`, not yet looked at.
pub(super) fn entries(files: &Files) -> Result<BTreeMap<String, Value>, String> {
    let document = Document::read(&files.servers())?;
    servers_of(&document).map(|servers| servers.into_iter().collect())
}

pub(super) fn records(files: &Files) -> Result<BTreeMap<String, Record>, String> {
    let document = Document::read(&files.record())?;
    let records = records_of(&document)?;
    let read = |(name, record): (String, Value)| {
        let record = Record::deserialize(record)
            .map_err(|error| format!("{}: {name}: {error}", document.shown))?;
        Ok((name, record))
    };
    records.into_iter().map(read).collect()
}

/// Add a server that was confirmed. There must not be one with this name yet.
pub fn add(files: &Files, name: &str, entry: &Value, confirmed: &Confirmed) -> Result<(), String> {
    let launch = super::Server::read(entry)?.launch;
    change(files, |servers, records| {
        if servers.keys().any(|other| other.eq_ignore_ascii_case(name)) {
            return Err(format!("there is a server {name:?} already"));
        }
        servers.insert(name.into(), entry.clone());
        records.insert(name.into(), record(&launch, confirmed));
        Ok(true)
    })
    .map(drop)
}

/// Record what was confirmed about a server, for the launch it was shown with.
pub fn confirm(
    files: &Files,
    name: &str,
    launch: &Launch,
    confirmed: &Confirmed,
) -> Result<(), String> {
    change(files, |_, records| {
        records.insert(name.into(), record(launch, confirmed));
        Ok(true)
    })
    .map(drop)
}

/// Take a server out of both files, and say whether it was in one.
pub fn remove(files: &Files, name: &str) -> Result<bool, String> {
    change(files, |servers, records| {
        let listed = servers.remove(name).is_some();
        let recorded = records.remove(name).is_some();
        Ok(listed || recorded)
    })
}

fn record(launch: &Launch, confirmed: &Confirmed) -> Value {
    json!(Record {
        launch: launch.fingerprint(),
        confirmed: confirmed.clone(),
    })
}

type Named = Map<String, Value>;

/// `edit` says whether there is something to write.
fn change(
    files: &Files,
    edit: impl FnOnce(&mut Named, &mut Named) -> Result<bool, String>,
) -> Result<bool, String> {
    let directory = &files.0;
    std::fs::create_dir_all(directory)
        .map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(directory.join("mcp.json.lock"))
        .and_then(|lock| lock.lock().map(|()| lock))
        .map_err(|error| format!("cannot lock the files in {}: {error}", directory.display()))?;

    let mut servers = Document::read(&files.servers())?;
    let mut records = Document::read(&files.record())?;
    let listed = servers_of(&servers)?;
    let mut named_servers = listed.clone();
    let mut named_records = records_of(&records)?;
    if !edit(&mut named_servers, &mut named_records)? {
        return Ok(false);
    }
    // First what is confirmed: without its entry that is nothing, and an entry
    // without it is a server that is off
    records.value = json!({"v": VERSION, "servers": named_records});
    records.write()?;
    // Written by the person, so it stays as it is if nothing in it is different
    if named_servers != listed {
        servers.value["mcpServers"] = Value::Object(named_servers);
        servers.write()?;
    }
    drop(lock);
    Ok(true)
}

fn servers_of(document: &Document) -> Result<Named, String> {
    let fields = document.fields()?;
    let unknown = |name: &&String| !["mcpServers", "$schema"].contains(&name.as_str());
    if let Some(name) = fields.keys().find(unknown) {
        return Err(format!("{}: unknown field {name:?}", document.shown));
    }
    named(document, fields.get("mcpServers"))
}

fn records_of(document: &Document) -> Result<Named, String> {
    let fields = document.fields()?;
    if fields.is_empty() {
        return Ok(Named::new());
    }
    if fields.get("v") != Some(&json!(VERSION)) {
        return Err(format!(
            "{}: it was written by another version of Lattice",
            document.shown
        ));
    }
    named(document, fields.get("servers"))
}

fn named(document: &Document, servers: Option<&Value>) -> Result<Named, String> {
    match servers {
        None => Ok(Named::new()),
        Some(Value::Object(servers)) => Ok(servers.clone()),
        Some(_) => Err(format!(
            "{}: the servers have to be an object, each under its name",
            document.shown
        )),
    }
}

/// One of the files, as it was when it was read.
struct Document {
    path: PathBuf,
    /// For errors
    shown: String,
    /// `None` = there is no such file
    bytes: Option<Vec<u8>>,
    value: Value,
}

impl Document {
    fn read(path: &Path) -> Result<Self, String> {
        let shown = path.display().to_string();
        // A person may keep it with their dotfiles: the link stays one
        let path = match path.canonicalize() {
            Ok(path) => path,
            Err(_) if path.is_symlink() => {
                return Err(format!("{shown} is a link to a file that is not there"));
            }
            Err(_) => path.to_path_buf(),
        };
        let bytes = bytes(&path).map_err(|error| format!("cannot read {shown}: {error}"))?;
        let value = match &bytes {
            None => json!({}),
            Some(bytes) => serde_json::from_slice(bytes)
                .map_err(|error| format!("{shown} is not valid JSON: {error}"))?,
        };
        Ok(Self {
            path,
            shown,
            bytes,
            value,
        })
    }

    fn fields(&self) -> Result<&Named, String> {
        let fields = self.value.as_object();
        fields.ok_or_else(|| format!("{}: it has to be an object", self.shown))
    }

    /// Replaces the file, unless somebody else has changed it meanwhile.
    fn write(&self) -> Result<(), String> {
        let failed =
            |error: &dyn std::fmt::Display| format!("cannot write {}: {error}", self.shown);
        let mut json = serde_json::to_vec_pretty(&self.value).map_err(|error| failed(&error))?;
        json.push(b'\n');
        if self.bytes.as_ref() == Some(&json) {
            return Ok(());
        }
        let directory = self.path.parent().unwrap_or(Path::new("."));
        // Only for its owner: an entry may hold a key
        let mut staged =
            tempfile::NamedTempFile::new_in(directory).map_err(|error| failed(&error))?;
        staged.write_all(&json).map_err(|error| failed(&error))?;
        staged
            .as_file()
            .sync_all()
            .map_err(|error| failed(&error))?;
        if bytes(&self.path).map_err(|error| failed(&error))? != self.bytes {
            return Err(failed(&"it has changed in the meantime. Try again"));
        }
        staged
            .persist(&self.path)
            .map_err(|error| failed(&error.error))?;
        Ok(())
    }
}

fn bytes(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}
