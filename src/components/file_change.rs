//! How `Write` and `Edit` change a file, so that it can be put back later.
//!
//! The ledger is told of a change, and has it, before the file is touched:
//! which file, what is in it, and what will be. A call that is cut short
//! leaves that much. The content itself is too much for an event, and may be
//! binary. It goes to a folder in the conversation's own directory, where only
//! the person can read it, and goes with the conversation.
//!
//! What is kept should be what gets replaced. Somebody else may save the file
//! in the meantime, so it is read again right before it is written, and if it
//! has changed, all of this starts over with what is there now. A save in the
//! very last moment, between that and the writing, can still be lost.

use std::collections::BTreeSet;
use std::fs::{File, Metadata};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::checkpoint::ObjectRef;
use crate::contracts::core_events as ce;
use crate::contracts::event::{EventDraft, EventEnvelope, EventTypeDecl};
use crate::kernel::host::Ctx;

use super::place;

#[cfg(all(test, unix))]
mod tests;

/// A file is about to be changed. The first cause is the call that does it.
pub const FILE_CHANGE: &str = "file.change";

/// Files larger than this are changed without keeping what was in them.
const LARGEST: u64 = 8 << 20;

/// Reading a file to keep it may take so long. The tools have ten seconds.
const PATIENCE: Duration = Duration::from_secs(3);

/// For the ledger to take an event. A little less than the tools have, so that
/// the answer is ours.
const RECORDED: Duration = Duration::from_secs(8);

/// So often somebody else may be faster before a change is given up.
const TRIES: usize = 5;

/// Between two looks at whether a wait is over
const LOOK_AGAIN: Duration = Duration::from_micros(500);

pub(super) fn declaration() -> EventTypeDecl {
    let mut before = json!({
        "type": ["object", "null"],
        "required": ["sha256", "bytes", "mode"],
        "properties": {
            "sha256": {"type": "string"},
            "bytes": {"type": "integer"},
            "mode": {"type": "integer", "description": "permission bits"},
        },
    });
    before["description"] = json!("null if there is no file; missing if it is not kept");
    EventTypeDecl::new(
        FILE_CHANGE,
        "A file is about to be changed. If somebody else changes it first, there is another one \
         for the same call, and the last one counts",
    )
    .with_schema(json!({
        "type": "object",
        "required": ["call", "path", "after"],
        "properties": {
            "call": {},
            "path": {"type": "string", "description": "of the file itself, links followed"},
            "before": before,
            "notKept": {"type": "string", "description": "why what was in the file is not kept"},
            "after": {
                "type": "object",
                "required": ["sha256", "bytes"],
                "properties": {
                    "sha256": {"type": "string"},
                    "bytes": {"type": "integer"},
                },
            },
            "newDirectories": {
                "type": "array",
                "items": {"type": "string"},
                "description": "that are made for the file, the outermost first"
            },
        },
    }))
}

/// Who is told of a change.
pub(super) trait Record {
    /// Where to keep what is replaced, or why it is not kept. `None` if the
    /// conversation is not recorded.
    fn originals(&self) -> Option<Result<PathBuf, String>>;
    /// Comes back when the change is on record. `false` if it never will be.
    fn tell(&self, change: Value) -> bool;
    fn cancelled(&self) -> bool;
}

/// The ledger of the conversation that asks for a change.
pub(super) struct Ledger<'a> {
    pub event: &'a EventEnvelope,
    pub ctx: &'a Ctx,
}

impl Record for Ledger<'_> {
    fn originals(&self) -> Option<Result<PathBuf, String>> {
        self.ctx.ledger_path().map(|ledger| match ledger.is_dir() {
            true => Ok(ledger.join("originals")),
            false => Err("this conversation is kept in one file, as older ones are".to_string()),
        })
    }

    fn tell(&self, mut change: Value) -> bool {
        change["call"] = self.event.payload["call"].clone();
        let log = self.ctx.log();
        let known = log.snapshot_end();
        // Through the injector, because what `emit` is given leaves only when
        // this delivery ends, and that is when the file has changed.
        let draft = EventDraft::new(FILE_CHANGE, &[&self.event.id], change);
        self.ctx.injector().emit("state", draft);
        let begun = Instant::now();
        while !self.cancelled() && begun.elapsed() < RECORDED {
            let mut refusals = Vec::new();
            let there = log.scan_back_headers(|header, _| {
                if header.seq <= known {
                    return Ok(Some(false));
                }
                if header.causes.contains(&self.event.id) {
                    match header.event_type.as_str() {
                        FILE_CHANGE => return Ok(Some(true)),
                        ce::ERROR => refusals.push(header.id.clone()),
                        _ => {}
                    }
                }
                Ok(None)
            });
            // An assembly with a manifest of its own may not know the event.
            // The kernel says so once for each, and the file can be changed.
            let refused = |id: &String| {
                let error = log.get(id).ok().flatten();
                error.is_some_and(|e| e.payload["detail"]["eventType"] == FILE_CHANGE)
            };
            match there {
                Ok(Some(true)) => return true,
                Ok(_) if refusals.iter().any(refused) => return true,
                Ok(_) => std::thread::sleep(LOOK_AGAIN),
                Err(_) => return false,
            }
        }
        false
    }

    fn cancelled(&self) -> bool {
        self.ctx.cancelled()
    }
}

/// What is at a place now.
pub(super) struct Found {
    state: State,
    /// Of the file, however large it is
    pub bytes: Option<u64>,
    /// What is in it, or why that is not known
    pub content: io::Result<Vec<u8>>,
}

enum State {
    Nothing,
    File {
        mode: u32,
    },
    /// Not a file, or nobody can tell
    Other,
}

pub(super) enum Failed {
    Cancelled,
    /// As the caller put it
    Refused(Value),
    Io(io::Error),
}

/// Change the file at `asked` to what `make` says for what is in it now.
/// `whole` if `make` needs all of that, however much it is. Gives what was
/// there and what is.
pub(super) fn change(
    asked: &Path,
    whole: bool,
    record: &dyn Record,
    make: &dyn Fn(&Found) -> Result<String, Value>,
) -> Result<(Found, String), Failed> {
    let originals = record.originals();
    let most = match (whole, &originals) {
        (true, _) => u64::MAX,
        (false, Some(Ok(_))) => LARGEST,
        (false, _) => 0,
    };
    for _ in 0..TRIES {
        // The place itself is used from here on. A `..` or a link on the way
        // could lead somewhere else the next time.
        let way = place::Walk::along(asked).map(|way| on_disk(way.end));
        let place = way.as_deref().unwrap_or(asked);
        let stop = || record.cancelled();
        let _alone = alone(place, &stop).ok_or(Failed::Cancelled)?;
        let found = match &way {
            Ok(place) => look(place, most, &stop),
            Err(why) => Found::unknown(io::Error::other(why.clone())),
        };
        if stop() {
            return Err(Failed::Cancelled);
        }
        let content = make(&found).map_err(Failed::Refused)?;
        if let Some(originals) = &originals {
            let told = record.tell(describe(place, &found, &content, originals));
            if stop() {
                return Err(Failed::Cancelled);
            }
            if !told {
                let why = "the change could not be recorded, so nothing was written";
                return Err(Failed::Io(io::Error::other(why)));
            }
        }
        if !found.is_still_at(place, most, &stop) {
            continue;
        }
        match put(place, &found, &content) {
            Ok(()) => return Ok((found, content)),
            // Somebody was faster
            Err(error)
                if matches!(found.state, State::Nothing)
                    && error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(Failed::Io(error)),
        }
    }
    let why = "somebody else keeps changing the file, so nothing was written";
    Err(Failed::Io(io::Error::new(io::ErrorKind::ResourceBusy, why)))
}

/// What the ledger is told, with what is there safely in `originals`.
fn describe(
    place: &Path,
    found: &Found,
    content: &str,
    originals: &Result<PathBuf, String>,
) -> Value {
    let mut change = json!({
        "path": place.to_string_lossy(),
        "after": {
            "sha256": format!("{:x}", Sha256::digest(content)),
            "bytes": content.len(),
        },
    });
    let kept = match (&found.state, &found.content, originals) {
        (State::Nothing, ..) => {
            change["before"] = Value::Null;
            let mut new: Vec<_> = place.ancestors().skip(1).collect();
            new.retain(|directory| !directory.exists());
            new.reverse();
            if !new.is_empty() {
                change["newDirectories"] = new
                    .iter()
                    .map(|directory| directory.to_string_lossy())
                    .collect();
            }
            return change;
        }
        _ if place.to_str().is_none() => Err("its path is no Unicode text".to_string()),
        (_, _, Err(why)) => Err(why.clone()),
        (State::File { mode }, Ok(old), Ok(originals)) => keep(originals, old)
            .map(|kept| json!({"sha256": kept.sha256, "bytes": kept.bytes, "mode": mode}))
            .map_err(|error| error.to_string()),
        (_, Err(why), _) => Err(why.to_string()),
        (State::Other, ..) => Err("it is no regular file".to_string()),
    };
    match kept {
        Ok(before) => change["before"] = before,
        Err(why) => change["notKept"] = json!(why),
    }
    change
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn keep(originals: &Path, content: &[u8]) -> io::Result<ObjectRef> {
    if content.len() as u64 > LARGEST {
        return Err(too_large());
    }
    crate::checkpoint::keep(originals, content)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn keep(_: &Path, _: &[u8]) -> io::Result<ObjectRef> {
    Err(io::ErrorKind::Unsupported.into())
}

fn too_large() -> io::Error {
    let why = format!("it is larger than {} MiB", LARGEST >> 20);
    io::Error::new(io::ErrorKind::FileTooLarge, why)
}

impl Found {
    fn unknown(why: io::Error) -> Self {
        Self {
            state: State::Other,
            bytes: None,
            content: Err(why),
        }
    }

    pub fn is_nothing(&self) -> bool {
        matches!(self.state, State::Nothing)
    }

    /// Whether nobody has changed the file since. This reads it again: some
    /// disks tell times by the second, and other things than the content change
    /// the times as well. What was not read is not kept, and nothing was made
    /// from it.
    fn is_still_at(&self, place: &Path, most: u64, stop: &dyn Fn() -> bool) -> bool {
        let now = || look(place, most, stop);
        match (&self.state, &self.content) {
            (State::Nothing, _) => now().is_nothing(),
            (State::File { mode: then }, Ok(old)) => {
                let now = now();
                matches!(now.state, State::File { mode } if mode == *then)
                    && now.content.is_ok_and(|now| now == *old)
            }
            _ => true,
        }
    }
}

/// Look at `place`, which has no links in it, and read up to `most`.
fn look(place: &Path, most: u64, stop: &dyn Fn() -> bool) -> Found {
    let about = match std::fs::symlink_metadata(place) {
        Ok(about) => about,
        Err(error) => {
            let nothing = error.kind() == io::ErrorKind::NotFound;
            let found = Found::unknown(error);
            return Found {
                state: if nothing {
                    State::Nothing
                } else {
                    State::Other
                },
                ..found
            };
        }
    };
    if about.is_dir() {
        return Found::unknown(io::ErrorKind::IsADirectory.into());
    }
    let no_file = || Found::unknown(io::Error::other("it is no regular file"));
    // Reading a pipe or a device may never end
    if !about.is_file() {
        return no_file();
    }
    // Asked of what was opened, because something else may be there by now
    let opened = open(place).and_then(|file| Ok((file.metadata()?, file)));
    let (about, file) = match opened {
        Ok((about, _)) if !about.is_file() => return no_file(),
        Ok((about, file)) => (about, Ok(file)),
        Err(error) => (about, Err(error)),
    };
    Found {
        state: State::File {
            mode: mode_of(&about),
        },
        bytes: Some(about.len()),
        content: file.and_then(|file| read(file, about.len(), most, stop)),
    }
}

fn read(mut file: File, size: u64, most: u64, stop: &dyn Fn() -> bool) -> io::Result<Vec<u8>> {
    let begun = Instant::now();
    let mut content = Vec::new();
    if size > most {
        return Err(too_large());
    }
    loop {
        let more = (&mut file).take(1 << 20).read_to_end(&mut content)?;
        if content.len() as u64 > most {
            return Err(too_large());
        }
        if more == 0 {
            return Ok(content);
        }
        if stop() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        // Who needs all of it can only wait
        if most != u64::MAX && begun.elapsed() > PATIENCE {
            let why = "reading it takes too long";
            return Err(io::Error::new(io::ErrorKind::TimedOut, why));
        }
    }
}

fn open(place: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    options.open(place)
}

fn put(place: &Path, found: &Found, content: &str) -> io::Result<()> {
    if !found.is_nothing() {
        return std::fs::write(place, content);
    }
    if let Some(parent) = place.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut new = File::options().write(true).create_new(true).open(place)?;
    new.write_all(content.as_bytes())
}

#[cfg(unix)]
fn mode_of(about: &Metadata) -> u32 {
    std::os::unix::fs::PermissionsExt::mode(&about.permissions()) & 0o7777
}

#[cfg(not(unix))]
fn mode_of(_: &Metadata) -> u32 {
    0o644
}

/// The same place in the spelling of the disk, which may know a name in
/// another letter case or composition as well.
fn on_disk(place: PathBuf) -> PathBuf {
    let known = place.ancestors().find_map(|above| {
        let real = above.canonicalize().ok()?;
        let rest = place.strip_prefix(above).ok()?;
        Some(match rest.as_os_str().is_empty() {
            true => real,
            false => real.join(rest),
        })
    });
    known.unwrap_or(place)
}

/// A file by its place, and by what it is: it can have several names.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Name {
    Place(PathBuf),
    #[cfg(unix)]
    File(u64, u64),
}

/// The files that are being changed in this process.
static CHANGING: Mutex<BTreeSet<Name>> = Mutex::new(BTreeSet::new());
static CHANGED: Condvar = Condvar::new();

/// Nobody else in this process changes the file while this exists.
struct Alone(Vec<Name>);

/// Wait until the file is free. Several calls run at the same time, and two of
/// them may be for one file. `None` if it is time to stop first: the other one
/// may hang.
fn alone(place: &Path, stop: &dyn Fn() -> bool) -> Option<Alone> {
    let mut names = vec![Name::Place(place.into())];
    #[cfg(unix)]
    if let Ok(about) = std::fs::symlink_metadata(place) {
        use std::os::unix::fs::MetadataExt;
        names.push(Name::File(about.dev(), about.ino()));
    }
    let mut changing = changing();
    while names.iter().any(|name| changing.contains(name)) {
        if stop() {
            return None;
        }
        let waited = CHANGED.wait_timeout(changing, Duration::from_millis(20));
        changing = waited.unwrap_or_else(|broken| broken.into_inner()).0;
    }
    changing.extend(names.iter().cloned());
    drop(changing);
    Some(Alone(names))
}

impl Drop for Alone {
    fn drop(&mut self) {
        changing().retain(|name| !self.0.contains(name));
        CHANGED.notify_all();
    }
}

fn changing() -> MutexGuard<'static, BTreeSet<Name>> {
    CHANGING.lock().unwrap_or_else(|broken| broken.into_inner())
}
