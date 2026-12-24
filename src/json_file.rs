//! A JSON file of settings or records in `~/.lattice`, replaced in one step.
//!
//! What cannot be read is never replaced, and neither is what somebody else has
//! changed since it was read. Whoever changes one holds its lock.

use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

/// Wait for the lock `name` in `directory`, which is made if need be. It is
/// held until the result is dropped.
pub(crate) fn lock(directory: &Path, name: &str) -> Result<File, String> {
    std::fs::create_dir_all(directory)
        .map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(directory.join(name))
        .and_then(|lock| lock.lock().map(|()| lock))
        .map_err(|error| format!("cannot lock the files in {}: {error}", directory.display()))
}

/// The file, as it was when it was read.
pub(crate) struct Document {
    path: PathBuf,
    /// For errors
    pub shown: String,
    /// `None` = there is no such file
    bytes: Option<Vec<u8>>,
    pub value: Value,
}

impl Document {
    pub fn read(path: &Path) -> Result<Self, String> {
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

    pub fn fields(&self) -> Result<&Map<String, Value>, String> {
        let fields = self.value.as_object();
        fields.ok_or_else(|| format!("{}: it has to be an object", self.shown))
    }

    /// Replaces the file, unless somebody else has changed it meanwhile.
    pub fn write(&self) -> Result<(), String> {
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
