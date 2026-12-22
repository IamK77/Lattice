//! Derived recovery state for official consumers. This is not an execution
//! checkpoint: only data folded from an already committed prefix belongs here.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::LogReader;

#[cfg(test)]
#[path = "log_checkpoint_tests.rs"]
mod tests;

const MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Shared by all readers of one live history, including legacy ledgers.
/// Only unfinished calls survive the fold; no event bodies are retained.
#[derive(Default, Debug)]
pub(super) struct PendingCache {
    entries: std::collections::HashMap<String, (u64, crate::contracts::core_events::PendingCalls)>,
    #[cfg(test)]
    observed_headers: u64,
}

/// Derived state bound to an exact committed prefix, not an execution snapshot.
pub struct Checkpoint<T> {
    pub through: u64,
    pub state: Option<T>,
    /// Why existing derived state could not be reused, even if there is other
    /// state now. Normal absence has no reason.
    pub cold_reason: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Data {
    format: u32,
    consumer: String,
    version: u32,
    stream: String,
    through: u64,
    prefix: [u8; 32],
    body: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    data: Data,
    checksum: [u8; 32],
}

fn path(root: &Path, consumer: &str) -> PathBuf {
    root.join(format!(
        "checkpoint-{:x}.json",
        Sha256::digest(consumer.as_bytes())
    ))
}

fn read(path: &Path) -> io::Result<Stored> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() || file.metadata()?.len() > MAX_BYTES {
        return Err(io::Error::other(
            "recovery checkpoint exceeds its read budget or is not a file",
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(io::Error::other(
            "recovery checkpoint grew beyond its read budget",
        ));
    }
    let stored: Stored = serde_json::from_slice(&bytes)?;
    let actual: [u8; 32] = Sha256::digest(serde_json::to_vec(&stored.data)?).into();
    if actual != stored.checksum {
        return Err(io::Error::other("recovery checkpoint checksum mismatch"));
    }
    Ok(stored)
}

impl LogReader {
    pub(super) fn pending_heads(&self, started_type: &str) -> io::Result<Vec<String>> {
        Ok(self.pending_calls(started_type)?.heads())
    }

    #[doc(hidden)]
    pub fn pending_requests(&self, started_type: &str) -> io::Result<Vec<String>> {
        Ok(self.pending_calls(started_type)?.requests())
    }

    fn pending_calls(
        &self,
        started_type: &str,
    ) -> io::Result<crate::contracts::core_events::PendingCalls> {
        let mut cache = self
            .pending
            .lock()
            .map_err(|_| io::Error::other("pending recovery cache lock poisoned"))?;
        let through = self.snapshot_end();
        let key = format!("kernel-pending:{started_type}");
        let (previous, mut state) = match cache.entries.get(started_type) {
            Some((previous, state)) => {
                if *previous == through {
                    return Ok(state.clone());
                }
                (*previous, state.clone())
            }
            None => {
                let checkpoint: super::Checkpoint<crate::contracts::core_events::PendingCalls> =
                    self.load_shared_checkpoint(&key, 2, through)?;
                // A missing cache is an expected cold path, not a terminal
                // message. In particular, legacy ledgers cannot persist it.
                (
                    checkpoint.through,
                    checkpoint.state.unwrap_or_else(|| {
                        crate::contracts::core_events::PendingCalls::new(started_type)
                    }),
                )
            }
        };
        self.visit_header_range(previous + 1, through, |batch| {
            for header in batch {
                state.observe(header.relations());
                #[cfg(test)]
                {
                    cache.observed_headers += 1;
                }
            }
        })?;
        if let Err(error) = self.save_checkpoint(&key, 2, through, &state) {
            eprintln!("cannot save derived recovery state for {key}: {error}");
        }
        // Publish only after the entire suffix was read successfully. Readers
        // of another EventLog never share this projection, even for one path.
        cache
            .entries
            .insert(started_type.to_owned(), (through, state.clone()));
        Ok(state)
    }

    /// Load consumer-owned data only when its version and source prefix match.
    /// Invalid derived state requests cold recovery; unreadable source is an error.
    pub fn load_checkpoint<T: DeserializeOwned>(
        &self,
        consumer: &str,
        version: u32,
        through: u64,
    ) -> io::Result<Checkpoint<T>> {
        self.load_checkpoint_from(consumer, version, through, false)
    }

    /// The same, but a branch may also start from what an ancestor saved within
    /// the shared history. Only for state that depends on nothing but the events:
    /// not on the stream it is read from, nor on files beside the ledger.
    pub(crate) fn load_shared_checkpoint<T: DeserializeOwned>(
        &self,
        consumer: &str,
        version: u32,
        through: u64,
    ) -> io::Result<Checkpoint<T>> {
        self.load_checkpoint_from(consumer, version, through, true)
    }

    fn load_checkpoint_from<T: DeserializeOwned>(
        &self,
        consumer: &str,
        version: u32,
        through: u64,
        shared: bool,
    ) -> io::Result<Checkpoint<T>> {
        let cold = |cold_reason: Option<String>| Checkpoint {
            through: 0,
            state: None,
            cold_reason,
        };
        let history = self
            .history
            .read()
            .map_err(|_| io::Error::other("log history lock poisoned"))?;
        if history.checkpoint_digest(0)?.is_none() {
            return Ok(cold(None));
        }
        let root = self
            .path
            .as_ref()
            .ok_or_else(|| io::Error::other("segmented history has no path"))?;
        // An ancestor's is only read. This stream saves its own from then on.
        let mut places = vec![(root.clone(), self.stream.clone(), through)];
        if shared {
            for (root, stream, last) in history.ancestors()? {
                places.push((root, stream, last.min(through)));
            }
        }
        let mut reason = None;
        for (root, stream, through) in places {
            let data = match read(&path(&root, consumer)) {
                Ok(stored) => stored.data,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => {
                    reason.get_or_insert(error.to_string());
                    continue;
                }
            };
            let own = stream == self.stream;
            if !own && data.stream == stream && data.through > through {
                // That ancestor went on and saved a later state. Nothing is wrong.
                continue;
            }
            if data.format != 1
                || data.consumer != consumer
                || data.version != version
                || data.stream != stream
                || data.through > through
                || data.through > history.len() as u64
            {
                reason.get_or_insert(
                    "recovery checkpoint identity, version or boundary mismatch".into(),
                );
                continue;
            }
            // Failure to read SOURCE metadata is fatal, not a reason to invent an
            // empty state. Only a bad derived cache is allowed to fall back.
            if history.checkpoint_digest(data.through)? != Some(data.prefix) {
                reason.get_or_insert(
                    "recovery checkpoint belongs to a different ledger prefix".into(),
                );
                continue;
            }
            match serde_json::from_str(&data.body) {
                Ok(state) => {
                    return Ok(Checkpoint {
                        through: data.through,
                        state: Some(state),
                        // Of a nearer one that could not be used
                        cold_reason: reason,
                    });
                }
                Err(error) => {
                    reason.get_or_insert(format!("incompatible recovery state: {error}"));
                }
            }
        }
        Ok(cold(reason))
    }

    /// Publish pure data folded from a committed prefix. Returns false for
    /// histories without a persistent recovery cache; never stores execution state.
    pub fn save_checkpoint<T: Serialize>(
        &self,
        consumer: &str,
        version: u32,
        through: u64,
        state: &T,
    ) -> io::Result<bool> {
        self.save_checkpoint_inner(consumer, version, through, state, false)
    }

    /// Only cache-file publication is optional. Source validation and state
    /// serialization still fail normally; never hide an unreadable ledger.
    pub(crate) fn save_checkpoint_best_effort<T: Serialize>(
        &self,
        consumer: &str,
        version: u32,
        through: u64,
        state: &T,
    ) -> io::Result<bool> {
        self.save_checkpoint_inner(consumer, version, through, state, true)
    }

    fn save_checkpoint_inner<T: Serialize>(
        &self,
        consumer: &str,
        version: u32,
        through: u64,
        state: &T,
        best_effort: bool,
    ) -> io::Result<bool> {
        // Serializes competing publishers sharing this reader and prevents a
        // late worker from replacing a newer checkpoint with an older one.
        let history = self
            .history
            .write()
            .map_err(|_| io::Error::other("log history lock poisoned"))?;
        let Some(prefix) = history.checkpoint_digest(through)? else {
            return Ok(false);
        };
        let root = self
            .path
            .as_ref()
            .ok_or_else(|| io::Error::other("segmented history has no path"))?;
        let target = path(root, consumer);
        if let Ok(prior) = read(&target) {
            let data = prior.data;
            if data.format == 1
                && data.consumer == consumer
                && data.version == version
                && data.stream == self.stream
                && data.through > through
                && data.through <= history.len() as u64
                && history.checkpoint_digest(data.through)? == Some(data.prefix)
            {
                return Ok(false);
            }
        }
        let data = Data {
            format: 1,
            consumer: consumer.into(),
            version,
            stream: self.stream.clone(),
            through,
            prefix,
            body: serde_json::to_string(state)?,
        };
        let checksum = Sha256::digest(serde_json::to_vec(&data)?).into();
        let bytes = serde_json::to_vec(&Stored { data, checksum })?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(io::Error::other(
                "recovery checkpoint exceeds its write budget",
            ));
        }
        // Everything above this boundary can inspect authoritative source
        // metadata. Only this publication step is allowed to fail softly.
        let published = (|| -> io::Result<bool> {
            let temporary = target.with_extension("next");
            let mut file = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&temporary)?;
            if !file.metadata()?.is_file() {
                return Err(io::Error::other(
                    "recovery checkpoint temporary is not a file",
                ));
            }
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::rename(&temporary, &target)?;
            File::open(root)?.sync_all()?;
            Ok(true)
        })();
        match published {
            Err(error) if best_effort => {
                eprintln!("cannot publish derived recovery state for {consumer}: {error}");
                Ok(false)
            }
            result => result,
        }
    }
}
