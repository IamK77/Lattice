//! Optimistic, non-destructive catalog editing shared by frontend writers.
//! The lock coordinates participating writers, not arbitrary external editors.
use crate::file_lock;
use crate::kernel::log::REDACTED;
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};

pub struct Snapshot {
    path: PathBuf,
    original: Option<Vec<u8>>,
    document: Value,
}

fn bytes(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

impl Snapshot {
    pub fn read(path: &Path) -> Result<Self, String> {
        let original = bytes(path)?;
        let document = match &original {
            Some(bytes) => serde_json::from_slice::<Value>(bytes).map_err(|e| {
                // Do not echo parser text: unexpected tokens can contain credentials.
                format!(
                    "{} is not valid JSON at line {}, column {}; refusing to rewrite it",
                    path.display(),
                    e.line(),
                    e.column()
                )
            })?,
            None => json!({"models": {}}),
        };
        if !document.is_object() || document.get("models").is_some_and(|v| !v.is_object()) {
            return Err(format!(
                "{} must contain a models object; refusing to rewrite it",
                path.display()
            ));
        }
        Ok(Self {
            path: path.into(),
            original,
            document,
        })
    }

    pub fn entry(&self, id: &str) -> Option<&Value> {
        self.document.get("models")?.get(id)
    }

    pub fn entries(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.document
            .get("models")
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(|models| models.iter())
            .map(|(id, spec)| (id.as_str(), spec))
    }

    pub fn insert(&mut self, id: &str, spec: Value) -> Result<(), String> {
        validate_name(id)?;
        if self.entry(id).is_some() {
            return Err(format!("{id:?} is already in the catalog"));
        }
        validate_entry(&spec)?;
        if self.document.get("models").is_none() {
            self.document["models"] = json!({});
        }
        self.document["models"]
            .as_object_mut()
            .expect("validated object")
            .insert(id.to_owned(), spec);
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> Result<(), String> {
        let removed = self
            .document
            .get_mut("models")
            .and_then(Value::as_object_mut)
            .and_then(|models| models.remove(id));
        removed.map(|_| ()).ok_or_else(|| {
            format!(
                "{} does not have a model called {id:?}",
                self.path.display()
            )
        })
    }

    /// Repair only the credential fields; preserve the target and unknown data.
    pub fn credential(&mut self, id: &str, field: &str, value: &str) -> Result<(), String> {
        match field {
            "apiKey" => validate_key(value)?,
            "apiKeyEnv" => validate_key_variable(value)?,
            _ => return Err("a credential is stored in apiKey or apiKeyEnv".into()),
        }
        let spec = self
            .document
            .get_mut("models")
            .and_then(|m| m.get_mut(id))
            .and_then(Value::as_object_mut)
            .ok_or("the selected model is not an object")?;
        spec.remove("apiKey");
        spec.remove("apiKeyEnv");
        spec.insert(field.into(), json!(value));
        Ok(())
    }

    pub fn save(self) -> Result<(), String> {
        if !cfg!(unix) && self.entries().any(|(_, spec)| spec.get("apiKey").is_some()) {
            return Err("cannot safely rewrite a catalog containing local keys on this platform; use environment references or a supported protected writer".into());
        }
        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        let mut options = std::fs::OpenOptions::new();
        options.create(true).read(true).write(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let lock = options
            .open(self.path.with_extension("json.lock"))
            .map_err(|e| format!("cannot open catalog lock: {e}"))?;
        file_lock::lock(&lock, "catalog is being edited; reload and try again")?;
        if bytes(&self.path)? != self.original {
            return Err("catalog changed during setup; reload before saving".into());
        }
        let mut staged = tempfile::NamedTempFile::new_in(parent)
            .map_err(|e| format!("cannot create private catalog staging file: {e}"))?;
        let result = (|| {
            verify_private(staged.as_file())?;
            serde_json::to_writer_pretty(staged.as_file_mut(), &self.document)
                .map_err(|_| "cannot serialize catalog".to_string())?;
            staged
                .write_all(b"\n")
                .map_err(|e| format!("cannot write catalog: {e}"))?;
            staged
                .as_file()
                .sync_all()
                .map_err(|e| format!("cannot flush catalog: {e}"))?;
            // Detect ordinary external edits during staging as well.
            if bytes(&self.path)? != self.original {
                return Err("catalog changed during save; reload before saving".into());
            }
            Ok(())
        })();
        if let Err(error) = result {
            return Err(cleanup(staged, error));
        }
        match staged.persist(&self.path) {
            Ok(_) => Ok(()),
            Err(error) => Err(cleanup(
                error.file,
                format!("cannot replace catalog: {}", error.error),
            )),
        }
    }
}

fn verify_private(file: &std::fs::File) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = file
            .metadata()
            .map_err(|e| e.to_string())?
            .permissions()
            .mode()
            & 0o777;
        if mode != 0o600 {
            return Err(
                "catalog staging file is not owner-only; refusing to write credentials".into(),
            );
        }
    }
    #[cfg(not(unix))]
    let _ = file;
    Ok(())
}

fn cleanup(file: tempfile::NamedTempFile, error: String) -> String {
    let path = file.path().to_owned();
    match file.close() {
        Ok(()) => error,
        Err(e) => format!(
            "{error}; sensitive staging data may remain at {}: {e}",
            path.display()
        ),
    }
}

pub fn validate_name(id: &str) -> Result<(), String> {
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c))
        || !id.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        return Err("use lower-case letters, digits, dot, dash or underscore, starting with a letter or digit".into());
    }
    Ok(())
}

/// The dialects an entry can name.
pub const ADAPTERS: [&str; 5] = [
    "openai",
    "anthropic",
    "responses",
    "interactions",
    "scripted",
];

/// The API formats a model service can speak, in the order they are offered: the
/// name an entry uses, and the one people read.
pub const API_FORMATS: [(&str, &str); 4] = [
    ("openai", "OpenAI Chat Completions"),
    ("responses", "OpenAI Responses"),
    ("anthropic", "Anthropic Messages"),
    ("interactions", "Google Interactions"),
];

/// The name people read for the `adapter` of an entry.
pub fn api_name(adapter: &str) -> &str {
    API_FORMATS
        .iter()
        .find(|(id, _)| *id == adapter)
        .map_or(adapter, |(_, name)| name)
}

/// What a new entry must satisfy whichever interface adds it: otherwise the
/// loader skips it, or no request can be made from it. Entries already in the
/// file are not judged again. Messages never repeat what was entered, because
/// a key can be typed into the wrong field.
pub fn validate_entry(spec: &Value) -> Result<(), String> {
    validate_target(spec)?;
    match (text(spec, "apiKey"), text(spec, "apiKeyEnv")) {
        // An offline script has nobody to present a key to.
        ("", "") if text(spec, "adapter") == "scripted" => Ok(()),
        ("", "") => Err(
            "a key is missing: enter the key itself, or the name of a variable holding it".into(),
        ),
        (key, "") => validate_key(key),
        ("", name) => validate_key_variable(name),
        _ => Err(
            "fill in ONE of the two key fields — writing both leaves it \
                  unsaid which one is meant"
                .into(),
        ),
    }
}

/// The dialect, the model and the address, without the credential.
pub fn validate_target(spec: &Value) -> Result<(), String> {
    let adapter = text(spec, "adapter");
    if !ADAPTERS.contains(&adapter) {
        return Err("no such dialect — use openai for Chat Completions, \
                    responses for Responses, interactions for Google Interactions, \
                    or anthropic for Messages"
            .into());
    }
    let model = text(spec, "model");
    if model.trim().is_empty() || model.chars().any(char::is_control) {
        return Err(
            "the endpoint has to be told which model to run, in one line of plain text".into(),
        );
    }
    if adapter == "scripted" {
        return Ok(());
    }
    validate_endpoint(text(spec, "baseUrl"))
}

/// Adapters append their own path, which a query or a fragment would swallow.
/// A login would be shown in the panel and recorded with the host name.
pub fn validate_endpoint(address: &str) -> Result<(), String> {
    // Parsing drops line breaks and encodes blanks, and would take what follows
    // for a part of the address, such as a key that was copied with it. At the
    // end, as from a variable, they do no harm.
    let gap = |c: char| c.is_whitespace() || c.is_control();
    if address.trim().contains(gap) {
        return Err("the endpoint address cannot contain blanks or line breaks".into());
    }
    let url = reqwest::Url::parse(address)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
        .ok_or("the endpoint needs a complete address, starting with https:// or http://")?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "the endpoint address cannot contain a login, a ? query or a # fragment".into(),
        );
    }
    Ok(())
}

/// `[redacted]` is what the ledger shows in place of a key; it lands here when
/// this file is written back from a recorded copy.
pub fn validate_key(key: &str) -> Result<(), String> {
    if key.trim().is_empty() || key.trim() == REDACTED || key.chars().any(char::is_control) {
        return Err(format!(
            "that is not a usable key — enter the real one, in one line, not {REDACTED}"
        ));
    }
    Ok(())
}

pub fn validate_key_variable(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.starts_with(|c: char| c.is_ascii_digit())
        || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(
            "a key variable is named with letters, digits and underscores, not starting with a digit — \
                    this field takes the name, not the key"
                .into(),
        );
    }
    Ok(())
}

fn text<'a>(spec: &'a Value, field: &str) -> &'a str {
    spec.get(field).and_then(Value::as_str).unwrap_or("")
}

#[cfg(test)]
mod tests;
