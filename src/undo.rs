//! Taking back what `Write` and `Edit` did to files since a point of the
//! conversation.
//!
//! The ledger says what each change replaced and what it put there (see
//! [`file_change`]). A file goes back only if what is in it now is what Lattice
//! left there, and nobody else changed it in between. All others stay as they
//! are and are named, each with the reason.
//!
//! [`points`] are what the person chooses from, [`plan`] says what would happen,
//! and the component [`file_undo`](crate::components::file_undo) does it when it
//! gets a [`Request`]. Taking back is a change too, and a point of its own.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::components::file_change::{self, FILE_CHANGE};
use crate::components::file_undo::{CHANNEL, FILE_RETURN, UNDONE};
use crate::components::{shell_tools::COMMAND_STARTED, subagent::STREAM_REQUESTED};
use crate::core_events as ce;
use crate::{EventEnvelope, EventLog, LogReader};

#[cfg(all(test, unix))]
mod tests;

/// What is or was in a file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Content {
    pub sha256: String,
    pub bytes: u64,
    /// Permission bits, where they are known
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
}

impl Content {
    fn is(&self, other: &Self) -> bool {
        (&self.sha256, self.bytes) == (&other.sha256, other.bytes)
    }
}

/// `None` is that there is no file.
pub type State = Option<Content>;

pub(crate) fn same(one: &State, other: &State) -> bool {
    match (one, other) {
        (Some(one), Some(other)) => one.is(other),
        (None, None) => true,
        _ => false,
    }
}

/// One file that goes back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Back {
    pub path: PathBuf,
    /// What is in it, and has to be when it is changed
    pub from: State,
    pub to: State,
    /// It was made by us and nothing is in it yet, so its mode may be wrong
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub only_made: bool,
}

/// One that stays as it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Left {
    pub path: PathBuf,
    pub why: Why,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// Somebody else changed it, during that time or after it
    Changed,
    /// What was in it is not there, with the reason
    NotKept(String),
    /// A call was cut short, and what is there is neither the old nor the new,
    /// nor a beginning of it. With the place where the old is kept.
    Unclear(Option<PathBuf>),
    /// It cannot be read or changed, with the reason
    Failed(String),
    /// Writing it failed half way, and it could not be put right
    Damaged(String),
    /// Taking back ended before it
    Stopped,
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Changed => write!(f, "somebody else changed it"),
            Self::NotKept(why) => write!(f, "what was in it was not kept: {why}"),
            Self::Unclear(None) => write!(f, "a change to it was cut short"),
            Self::Unclear(Some(kept)) => write!(
                f,
                "a change to it was cut short. What was in it before is in {}",
                kept.display()
            ),
            Self::Failed(why) | Self::Damaged(why) => write!(f, "{why}"),
            Self::Stopped => write!(f, "this was stopped before it"),
        }
    }
}

/// What the person confirmed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// For whoever asked, to know the answer by
    pub request: String,
    /// Back to right before the event with this number
    pub since: u64,
    /// Whether that is an undo, which is taken back itself then
    #[serde(default)]
    pub is_undo: bool,
    /// What stands there, for people to read
    pub before: String,
    pub files: Vec<Back>,
    pub directories: Vec<PathBuf>,
}

/// A place in the conversation to go back to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Point {
    pub seq: u64,
    pub time: String,
    pub what: What,
    /// So many files were to be changed from here to the next point
    pub files: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum What {
    /// The person said this, with images as in the payload of the message
    Said { text: String, images: Vec<Value> },
    /// Changes were taken back, to before this
    Undone { before: String },
}

/// What taking back would do. Nothing has happened yet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub back: Vec<Back>,
    pub left: Vec<Left>,
    /// Made for the files that are removed, the innermost first. Those that are
    /// empty then go.
    pub directories: Vec<PathBuf>,
    /// Commands that ran in that time. What they did stays.
    pub commands: Vec<String>,
    /// Experts that were asked in that time. What they changed stays.
    pub experts: usize,
}

impl Plan {
    pub fn changes_something(&self) -> bool {
        !self.back.is_empty() || !self.directories.is_empty()
    }
}

/// A change as the ledger has it.
#[derive(Clone)]
struct Change {
    seq: u64,
    /// The event that asked for it
    request: String,
    path: PathBuf,
    /// Or why it is not known
    before: Result<State, String>,
    after: State,
    /// Whether it is certain that it was made
    made: bool,
    /// Nobody has said how it ended, as after a kill, or the file is known to
    /// be damaged. Only then can there be a beginning of it.
    is_open: bool,
    /// By taking changes back, not by a call
    is_return: bool,
    directories: Vec<PathBuf>,
}

/// Everything to go back to, the newest first.
pub fn points(log: &LogReader) -> std::io::Result<Vec<Point>> {
    let mut points = Vec::new();
    let mut files = BTreeSet::new();
    let wanted = [
        ce::USER_MESSAGE,
        ce::EXTERNAL_INPUT,
        FILE_CHANGE,
        FILE_RETURN,
    ];
    log.scan_back_types::<()>(&wanted, |event, _| {
        let what = match event.event_type.as_str() {
            FILE_CHANGE | FILE_RETURN => {
                files.insert(event.payload["path"].to_string());
                None
            }
            // One with a cause is what somebody made of the message
            ce::USER_MESSAGE if event.causes.is_empty() => Some(What::Said {
                text: event.payload["text"].as_str().unwrap_or("").to_string(),
                images: event.payload["images"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default(),
            }),
            ce::EXTERNAL_INPUT if event.payload["channel"] == CHANNEL && !files.is_empty() => {
                Some(What::Undone {
                    before: event.payload["before"].as_str().unwrap_or("").to_string(),
                })
            }
            _ => None,
        };
        if let Some(what) = what {
            points.push(Point {
                seq: event.seq,
                time: event.time.clone(),
                what,
                files: std::mem::take(&mut files).len(),
            });
        }
        Ok(None)
    })?;
    Ok(points)
}

/// What was replaced, in the ledger at `path` and in those that it branches from.
pub(crate) struct Originals(Vec<PathBuf>);

impl Originals {
    pub fn of(path: &Path) -> Self {
        let mut all = Vec::new();
        let mut ledger = Some(path.to_path_buf());
        while let Some(path) = ledger {
            all.push(path.join("originals"));
            // What cannot be found there is missed by name later
            let from = EventLog::branch_point(&path).ok().flatten();
            ledger = from.map(|from| from.path).filter(|_| all.len() < 1000);
        }
        Self(all)
    }

    /// The file that should have it. What is in it is not looked at.
    fn place(&self, of: &Content) -> Option<PathBuf> {
        let places = self.0.iter().map(|folder| folder.join(&of.sha256));
        places.into_iter().find(|place| {
            let about = std::fs::symlink_metadata(place);
            about.is_ok_and(|about| about.len() == of.bytes)
        })
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn read(&self, of: &Content) -> Result<Vec<u8>, Why> {
        let object = crate::checkpoint::ObjectRef {
            sha256: of.sha256.clone(),
            bytes: of.bytes,
        };
        let mut why = GONE.to_string();
        for folder in &self.0 {
            match crate::checkpoint::kept(folder, &object) {
                Ok(content) => return Ok(content),
                Err(error) if folder.join(&of.sha256).exists() => why = error.to_string(),
                Err(_) => {}
            }
        }
        Err(Why::NotKept(why))
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    pub fn read(&self, _: &Content) -> Result<Vec<u8>, Why> {
        Err(Why::NotKept("this system is not supported".to_string()))
    }
}

const GONE: &str = "it is not where it was put";

/// What it takes to go back to right before the event with number `since`.
pub fn plan(log: &LogReader, since: u64) -> std::io::Result<Plan> {
    let mut plan = Plan::default();
    let mut files: BTreeMap<PathBuf, Vec<Change>> = BTreeMap::new();
    for change in changes(log, since, &mut plan)? {
        files.entry(change.path.clone()).or_default().push(change);
    }
    let known = Known {
        log,
        originals: Originals::of(log.path().unwrap_or(Path::new(""))),
    };
    for (path, changes) in one_each(files) {
        let last = changes.last().expect("each has one");
        // Whether nobody ended it, and whether it was to make the file
        let changes_end = Some((last.is_open, last.before.as_ref().ok().cloned().flatten()));
        let is_removed = last.is_return && last.after.is_none();
        let found = known.way_back(&path, &changes).and_then(|way| match way {
            // Only in tests there is nothing on the disk
            Some((_, Some(to))) if log.path().is_some() && known.originals.place(&to).is_none() => {
                Err(Why::NotKept(GONE.to_string()))
            }
            Some((Some(_), _)) if is_protected(&path) => {
                Err(Why::Failed("it is write-protected".to_string()))
            }
            way => Ok(way),
        });
        match found {
            Ok(Some((from, to))) => {
                if to.is_none() {
                    let made = changes.into_iter().flat_map(|change| change.directories);
                    plan.directories.extend(made);
                }
                let only_made = match (changes_end, &from) {
                    (Some((true, None)), Some(now)) => now.bytes == 0,
                    _ => false,
                };
                plan.back.push(Back {
                    path,
                    from,
                    to,
                    only_made,
                });
            }
            // An undo that was cut short has removed it, and not come to these
            Ok(None) if changes_end.is_some_and(|(is_open, _)| is_open) && is_removed => {
                let made = changes.into_iter().flat_map(|change| change.directories);
                plan.directories.extend(made);
            }
            Ok(None) => {}
            Err(why) => plan.left.push(Left { path, why }),
        }
    }
    // Longer paths are further in
    plan.directories
        .sort_by_key(|path| std::cmp::Reverse(path.components().count()));
    let mut seen = HashSet::new();
    plan.directories.retain(|path| seen.insert(path.clone()));
    plan.directories.retain(|path| path.is_dir());
    Ok(plan)
}

fn is_protected(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|about| about.permissions().readonly())
}

/// The changes to one file together, also if it had several names: another
/// letter case, or a hard link. It has the name of the last change.
fn one_each(files: BTreeMap<PathBuf, Vec<Change>>) -> BTreeMap<PathBuf, Vec<Change>> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let mut by_file: BTreeMap<(u64, u64), Vec<PathBuf>> = BTreeMap::new();
        for path in files.keys() {
            if let Ok(about) = std::fs::symlink_metadata(path) {
                // Removing one name of several would not remove the file
                let is_new = files[path][0].before == Ok(None);
                if about.nlink() == 1 || !is_new {
                    let names = by_file.entry((about.dev(), about.ino())).or_default();
                    names.push(path.clone());
                }
            }
        }
        let mut files = files;
        // One that is not there any more has only its name. If it was renamed in
        // letter case alone, the one goes on where the other ends.
        let mut gone: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
        for path in files.keys().filter(|path| path.symlink_metadata().is_err()) {
            let name = path.to_string_lossy().to_lowercase();
            gone.entry(name).or_default().push(path.clone());
        }
        let gone = gone.into_values().filter(|names| {
            let mut all: Vec<_> = names.iter().flat_map(|name| &files[name]).collect();
            all.sort_by_key(|change| change.seq);
            all.windows(2).all(|two| {
                let goes_on =
                    |before: &State| two[0].after.is_some() && same(before, &two[0].after);
                two[0].path == two[1].path || two[1].before.as_ref().is_ok_and(goes_on)
            })
        });
        let gone: Vec<_> = gone.collect();
        let several = by_file.into_values().chain(gone);
        for names in several.filter(|names| names.len() > 1) {
            let of_one = names.iter().filter_map(|name| files.remove(name));
            let mut changes: Vec<_> = of_one.flatten().collect();
            changes.sort_by_key(|change| change.seq);
            let last = changes.last().expect("each has one").path.clone();
            files.insert(last, changes);
        }
        files
    }
    #[cfg(not(unix))]
    files
}

/// What there is to judge a file by.
struct Known<'a> {
    log: &'a LogReader,
    originals: Originals,
}

impl Known<'_> {
    /// From what is in the file now to what was in it before all of these
    /// changes. `None` if that is the same.
    fn way_back(&self, path: &Path, changes: &[Change]) -> Result<Option<(State, State)>, Why> {
        let first = changes[0].before.clone().map_err(Why::NotKept)?;
        let now = file_change::state_of(path);
        // Whoever did that, there is nothing left to do
        if now.as_ref().is_ok_and(|now| same(now, &first)) {
            return Ok(None);
        }
        let kept = || self.originals.place(first.as_ref()?);
        // What can be in the file after each change. One that was cut short may
        // have been made or not, or only begun.
        let mut possible = vec![first.clone()];
        let mut unfinished: Option<&Change> = None;
        for change in changes {
            let before = change.before.clone().map_err(Why::NotKept)?;
            let read = || self.originals.read(before.as_ref()?).ok();
            if !possible.iter().any(|state| same(state, &before))
                && !unfinished.is_some_and(|change| self.is_begun(change, &before, &read))
            {
                // What this change found, no change of ours had left
                return Err(match unfinished {
                    Some(_) => Why::Unclear(kept()),
                    None => Why::Changed,
                });
            }
            (possible, unfinished) = match change.made {
                true => (vec![change.after.clone()], None),
                false => {
                    let open = change.is_open.then_some(change);
                    (vec![before, change.after.clone()], open)
                }
            };
        }
        let now = now?;
        let read = || std::fs::read(path).ok();
        if possible.iter().any(|state| same(state, &now))
            || unfinished.is_some_and(|change| self.is_begun(change, &now, &read))
        {
            return Ok(Some((now, first)));
        }
        Err(match unfinished {
            Some(_) => Why::Unclear(kept()),
            None => Why::Changed,
        })
    }

    /// Whether `state` is what is there when `change` is cut short: a file is
    /// emptied and then written. An empty one has nothing to lose, and of the
    /// others it has to be known that they are a beginning. If they are one of
    /// the old content as well, somebody may have shortened that.
    fn is_begun(&self, change: &Change, state: &State, read: &dyn Fn() -> Option<Vec<u8>>) -> bool {
        let (Some(state), Some(after)) = (state, &change.after) else {
            return false;
        };
        if state.bytes == 0 {
            return true;
        }
        if state.bytes >= after.bytes {
            return false;
        }
        let content = self.originals.read(after).ok().or_else(|| {
            let request = self.log.get(&change.request).ok()??;
            let content = request.payload["arguments"]["content"].as_str()?;
            Some(content.as_bytes().to_vec())
        });
        let is_beginning = |content: Vec<u8>| {
            let there = read()?;
            let old = match change.before.as_ref().ok()? {
                Some(old) => self.originals.read(old).ok()?,
                None => Vec::new(),
            };
            Some(content.starts_with(&there) && !old.starts_with(&there))
        };
        content.and_then(is_beginning).unwrap_or(false)
    }
}

/// The changes that were made to files from `since` on, in their order, and
/// what else happened.
fn changes(log: &LogReader, since: u64, plan: &mut Plan) -> std::io::Result<Vec<Change>> {
    // By what asked for it. A request to take back is for many files.
    let mut found: Vec<((String, Option<PathBuf>), Change)> = Vec::new();
    let mut done = HashSet::new();
    // By whom. If Lattice is killed, others say that a call has ended.
    let mut answered = HashSet::new();
    let mut damaged = HashSet::new();
    let wanted = [
        FILE_CHANGE,
        FILE_RETURN,
        UNDONE,
        ce::TOOL_EXEC_COMPLETED,
        ce::TOOL_EXEC_STARTED,
        COMMAND_STARTED,
        STREAM_REQUESTED,
    ];
    // A call that was refused has not run, so the call alone says nothing
    let mut ran = HashSet::new();
    log.scan_back_types(&wanted, |event, _| {
        if event.seq < since {
            return Ok(Some(()));
        }
        let request = event.causes.first().cloned().unwrap_or_default();
        match event.event_type.as_str() {
            ce::TOOL_EXEC_COMPLETED => {
                answered.insert((request.clone(), event.source.clone()));
                if event.payload["error"]["damaged"] == true {
                    damaged.insert((request.clone(), None));
                }
                if event.payload["status"] == "ok" {
                    done.insert((request, None));
                }
            }
            UNDONE => {
                if event.payload["cutShort"] != true {
                    answered.insert((request.clone(), event.source.clone()));
                }
                for file in event.payload["files"].as_array().into_iter().flatten() {
                    let by = (request.clone(), file["path"].as_str().map(PathBuf::from));
                    if file["damaged"] == true {
                        damaged.insert(by.clone());
                    }
                    if file["done"] == true {
                        done.insert(by);
                    }
                }
            }
            COMMAND_STARTED => drop(ran.insert(request)),
            ce::TOOL_EXEC_STARTED => {
                if ran.remove(&event.id) {
                    let command = event.payload["arguments"]["command"].as_str();
                    plan.commands.push(command.unwrap_or_default().to_string());
                }
            }
            STREAM_REQUESTED => plan.experts += 1,
            // From the newest: only the last one for a call led to a change
            kind => {
                let mut change = read(event);
                change.is_return = kind == FILE_RETURN;
                change.is_open = !answered.contains(&(request.clone(), event.source.clone()));
                let by = (request, change.is_return.then(|| change.path.clone()));
                if found.iter().all(|(other, _)| *other != by) {
                    found.push((by, change));
                }
            }
        }
        Ok(None)
    })?;
    // They were found from the newest
    plan.commands.reverse();
    let changes = found.into_iter().rev().map(|(by, change)| Change {
        made: done.contains(&by),
        is_open: change.is_open || damaged.contains(&by),
        ..change
    });
    Ok(changes.collect())
}

fn read(event: &EventEnvelope) -> Change {
    let payload = &event.payload;
    let state = |value: &Value| Option::<Content>::deserialize(value).map_err(|e| e.to_string());
    let before = match (payload.get("before"), payload["notKept"].as_str()) {
        (Some(before), _) => state(before),
        (None, Some(why)) => Err(why.to_string()),
        (None, None) => Err("the record does not say what was in it".to_string()),
    };
    let directories = payload["newDirectories"].as_array().into_iter().flatten();
    Change {
        seq: event.seq,
        request: event.causes.first().cloned().unwrap_or_default(),
        path: PathBuf::from(payload["path"].as_str().unwrap_or_default()),
        before,
        after: state(&payload["after"]).unwrap_or_default(),
        made: false,
        is_open: false,
        is_return: false,
        directories: directories
            .filter_map(Value::as_str)
            .map(PathBuf::from)
            .collect(),
    }
}
