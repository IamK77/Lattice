//! Reading and changing the two files.
//!
//! They are changed together, under one lock, and each is replaced in one step.
//! What cannot be read is never replaced.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::json_file::{self, Document};

use super::{Confirmed, Files, Reach};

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
    let reach = super::Server::read(entry)?.reach;
    change(files, |servers, records| {
        if servers.keys().any(|other| other.eq_ignore_ascii_case(name)) {
            return Err(format!("there is a server {name:?} already"));
        }
        servers.insert(name.into(), entry.clone());
        records.insert(name.into(), record(&reach, confirmed));
        Ok(true)
    })
    .map(drop)
}

/// Record what was confirmed about a server, for the way it was shown with.
pub fn confirm(
    files: &Files,
    name: &str,
    reach: &Reach,
    confirmed: &Confirmed,
) -> Result<(), String> {
    change(files, |_, records| {
        records.insert(name.into(), record(reach, confirmed));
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

fn record(reach: &Reach, confirmed: &Confirmed) -> Value {
    json!(Record {
        launch: reach.fingerprint(),
        confirmed: confirmed.clone(),
    })
}

type Named = Map<String, Value>;

/// `edit` says whether there is something to write.
fn change(
    files: &Files,
    edit: impl FnOnce(&mut Named, &mut Named) -> Result<bool, String>,
) -> Result<bool, String> {
    let lock = json_file::lock(&files.0, "mcp.json.lock")?;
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
