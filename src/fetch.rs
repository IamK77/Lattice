//! Fetching a folder from a source: the shared half of "install from
//! somewhere", used by the skill library and by the workshop.
//!
//! What a source holds is somebody else's work, and the source itself is often
//! the model's choice. So it is a folder or an `https://` address and nothing
//! else, nothing in it runs here, and git gets neither the keys in Lattice's
//! environment nor the person's own settings. What arrives is regular files,
//! up to a limit.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use reqwest::Url;

use crate::view::printable;

mod copy;
mod git;
mod public;

pub(crate) use copy::{is_byproduct, may_be_byproduct, Most};
#[cfg(test)]
mod tests;

/// For the whole of a fetch. The handler of `InstallSkill` has 120 seconds.
const TIME: Duration = Duration::from_secs(110);

/// The beginning of the name of a folder that a fetch works in. Lattice 0.3
/// and older had one, of just this name.
const ROOM: &str = ".staging";

/// A file in it that is locked as long as somebody needs the folder. That can be
/// long: until a person has read what is in a skill.
const IN_USE: &str = "in-use";

/// Without that file, which older versions do not make and not every disk can
/// lock, a folder of this age is left from a fetch that was killed.
const LEFT: Duration = Duration::from_secs(60 * 60);

/// Until then the file may not be there yet.
const NEW: Duration = Duration::from_secs(60);

const FOLDER_OR_ADDRESS: &str = "a source is a folder on this machine or an https:// address of \
     a Git repository. For a private repository, or one reached another way, clone it yourself \
     and give the folder";

/// Where the address of a source may lead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// The person gave it.
    Anywhere,
    /// The model chose it, so to the public network only.
    Public,
}

#[derive(Debug)]
pub(crate) enum FetchError {
    /// The caller was cancelled mid-fetch (interrupt, deadline)
    Cancelled,
    /// The source could not be fetched; the message says why
    Failed(String),
}

fn failed(why: impl Into<String>) -> FetchError {
    FetchError::Failed(why.into())
}

/// A source that is here, with nothing chosen from it yet. Dropping it takes
/// away what was fetched.
#[derive(Debug)]
pub(crate) struct Obtained {
    room: tempfile::TempDir,
    in_use: Option<std::fs::File>,
    library: PathBuf,
    root: PathBuf,
    begun: Instant,
    /// Which one it is, if it came from a repository
    pub commit: Option<String>,
}

/// What was fetched, still in a folder of its own within the library. Dropping
/// it takes everything away that has not been put in place.
#[derive(Debug)]
pub(crate) struct Fetched {
    room: tempfile::TempDir,
    /// Locked until this is dropped
    _in_use: Option<std::fs::File>,
    library: PathBuf,
    /// What of the source is not here as it is there, for people to read
    pub left_out: Option<String>,
}

pub(crate) enum NotPlaced {
    /// Something has this name already
    Exists,
    Failed(std::io::Error),
}

impl Fetched {
    pub fn folder(&self) -> PathBuf {
        self.room.path().join("content")
    }

    /// The folder of its own that all of it is in.
    pub fn room(&self) -> PathBuf {
        self.room.path().to_path_buf()
    }

    /// Take what has this name in the library out of the way. It goes when this
    /// is dropped.
    pub fn set_aside(&self, name: &str) -> std::io::Result<()> {
        let old = self.room.path().join("old");
        match std::fs::rename(self.library.join(name), old) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            moved => moved,
        }
    }

    /// Put it into the library under this name, whole or not at all.
    pub fn place(self, name: &str) -> Result<(), NotPlaced> {
        if !is_folder_name(name) {
            return Err(NotPlaced::Failed(std::io::ErrorKind::InvalidInput.into()));
        }
        let place = self.library.join(name);
        if place.symlink_metadata().is_ok() {
            return Err(NotPlaced::Exists);
        }
        std::fs::rename(self.folder(), &place).map_err(|error| match error.kind() {
            // Another installation was faster
            std::io::ErrorKind::DirectoryNotEmpty | std::io::ErrorKind::AlreadyExists => {
                NotPlaced::Exists
            }
            _ => NotPlaced::Failed(error),
        })
    }
}

/// Whether this names one folder in a library, and no place outside it.
pub(crate) fn is_folder_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && !name.starts_with(['.', '-'])
        && !name.contains(['/', '\\'])
        && is_plain(name)
}

/// Whether text reads as what it is: one line, with nothing unseen in it.
fn is_plain(text: &str) -> bool {
    !text.contains('\n') && printable(text) == text
}

pub(crate) fn source_basename(source: &str) -> String {
    let trimmed = source.trim_end_matches('/');
    let base = trimmed.rsplit(['/', ':']).next().unwrap_or(trimmed);
    base.trim_end_matches(".git").to_string()
}

#[derive(Debug, PartialEq)]
enum Source {
    Folder(PathBuf),
    Repository(Url),
}

impl Source {
    fn read(source: &str) -> Result<Self, String> {
        if !is_plain(source) {
            return Err("the source has characters that cannot be seen".to_string());
        }
        if source.trim().is_empty() || source.starts_with('-') {
            return Err(FOLDER_OR_ADDRESS.to_string());
        }
        if !source.contains("://") {
            return Ok(Self::Folder(source.into()));
        }
        let url = Url::parse(source).map_err(|e| format!("the address cannot be read: {e}"))?;
        if url.scheme() != "https" {
            return Err(FOLDER_OR_ADDRESS.to_string());
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(
                "the address holds a name or a password. It stays wherever the address was \
                 written: in the record of a conversation, or in the history of your shell. \
                 Change the password if it is a real one, clone the repository yourself, and \
                 give the folder"
                    .to_string(),
            );
        }
        Ok(Self::Repository(url))
    }
}

/// Fetch all of `source` into a new folder within `library`, which has to exist.
pub(crate) fn fetch(
    source: &str,
    library: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<Fetched, FetchError> {
    obtain(source, None, Reach::Anywhere, library, cancelled)?.take(None, &copy::MOST, cancelled)
}

/// Get `source`, for a repository at `reference`: a branch, a tag or a commit.
pub(crate) fn obtain(
    source: &str,
    reference: Option<&str>,
    reach: Reach,
    library: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<Obtained, FetchError> {
    let source = Source::read(source).map_err(failed)?;
    let begun = Instant::now();
    let route = match (&source, reach) {
        (Source::Repository(url), Reach::Public) => {
            Some(public::route(url, &|| go_on(begun, TIME, cancelled))?)
        }
        _ => None,
    };
    let by = By {
        protocol: "https",
        route,
    };
    let left = TIME.saturating_sub(begun.elapsed());
    obtain_from(&source, reference, &by, library, left, cancelled)
}

/// The address of a source, if it is one, as git gets it. Letters of another
/// alphabet that look like those of a known name are written out there.
pub(crate) fn address(source: &str) -> Option<String> {
    match Source::read(source) {
        Ok(Source::Repository(url)) => Some(url.to_string()),
        _ => None,
    }
}

fn no_room(error: std::io::Error) -> FetchError {
    failed(format!("cannot prepare the installation: {error}"))
}

/// Whether to go on, for what has begun at `begun` and may take `time`.
fn go_on(begun: Instant, time: Duration, cancelled: &dyn Fn() -> bool) -> Result<(), FetchError> {
    match (cancelled(), begun.elapsed() > time) {
        (true, _) => Err(FetchError::Cancelled),
        (_, true) => Err(failed(format!(
            "the source was not here after {} seconds",
            time.as_secs()
        ))),
        _ => Ok(()),
    }
}

/// How git may get to a repository.
struct By<'a> {
    /// The one that it may speak. Tests have no `https` server.
    protocol: &'a str,
    route: Option<public::Route>,
}

fn obtain_from(
    source: &Source,
    reference: Option<&str>,
    by: &By,
    library: &Path,
    time: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Result<Obtained, FetchError> {
    let begun = Instant::now();
    // Without links, for git, which runs somewhere else
    let library = library.canonicalize().map_err(no_room)?;
    clear(&library);
    let room = tempfile::Builder::new()
        .prefix(&format!("{ROOM}-"))
        .tempdir_in(&library)
        .map_err(no_room)?;
    let in_use = std::fs::File::create_new(room.path().join(IN_USE)).map_err(no_room)?;
    let in_use = in_use.try_lock().is_ok().then_some(in_use);
    if in_use.is_none() {
        let _ = std::fs::remove_file(room.path().join(IN_USE));
    }
    let (root, commit) = match source {
        // It would arrive as Git's own files, and not as those that are in it
        Source::Folder(folder)
            if folder.join("HEAD").is_file()
                && ["objects", "refs"]
                    .iter()
                    .all(|part| folder.join(part).is_dir()) =>
        {
            return Err(failed(
                "this is a Git repository without a working folder. Clone it and give the folder",
            ))
        }
        Source::Folder(_) if reference.is_some() => {
            return Err(failed(
                "a folder has no branches or tags to choose from. It is taken as it is",
            ))
        }
        Source::Folder(folder) if !folder.is_dir() => {
            return Err(failed(format!(
                "there is no folder {}: {FOLDER_OR_ADDRESS}",
                quoted(&folder.display().to_string(), 200),
            )))
        }
        Source::Folder(folder) => (folder.canonicalize().map_err(no_room)?, None),
        Source::Repository(url) => {
            let home = room.path().join("home");
            std::fs::create_dir(&home).map_err(no_room)?;
            let clone = room.path().join("clone");
            let git = git::Git {
                protocol: by.protocol,
                home: &home,
                route: by.route.as_ref(),
                go_on: &|| go_on(begun, time, cancelled),
            };
            let commit = git.clone(url.as_str(), reference, &clone)?;
            (clone, Some(commit))
        }
    };
    Ok(Obtained {
        room,
        in_use,
        library,
        root,
        begun,
        commit,
    })
}

impl Obtained {
    /// The folders in it that have a file of this name, from the top, each as
    /// its path in it. No more than `most`.
    pub fn folders_with(
        &self,
        file: &str,
        most: usize,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<PathBuf>, FetchError> {
        let go_on = || go_on(self.begun, TIME, cancelled);
        copy::folders_with(&self.root, file, most, &go_on)
    }

    /// Copy one folder of it, or all of it, to where it can be put in place.
    pub fn take(
        self,
        folder: Option<&Path>,
        most: &Most,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Fetched, FetchError> {
        let from = match folder {
            None => self.root.clone(),
            Some(folder) => copy::within(&self.root, folder).map_err(failed)?,
        };
        let content = self.room.path().join("content");
        let begun = self.begun;
        let left_out = copy::folder(&from, &content, self.room.path(), most, &|| {
            go_on(begun, TIME, cancelled)
        })?;
        Ok(Fetched {
            room: self.room,
            _in_use: self.in_use,
            library: self.library,
            left_out,
        })
    }
}

/// Take away what fetches left here that were killed.
fn clear(library: &Path) {
    for entry in std::fs::read_dir(library).into_iter().flatten().flatten() {
        let is_ours = entry.file_name().to_str().is_some_and(is_room);
        let about = entry.metadata().ok().filter(|about| about.is_dir());
        let Some(about) = about.filter(|_| is_ours) else {
            continue;
        };
        let age = about.modified().ok().and_then(|then| then.elapsed().ok());
        let age = age.unwrap_or_default();
        let in_use = std::fs::File::open(entry.path().join(IN_USE));
        let is_left = match in_use.map(|file| file.try_lock()) {
            Ok(Ok(())) => age > NEW,
            Ok(Err(std::fs::TryLockError::WouldBlock)) => false,
            Ok(Err(std::fs::TryLockError::Error(_))) | Err(_) => age > LEFT,
        };
        if is_left {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Whether a fetch gave a folder this name: `tempfile` adds six letters or
/// digits. Another name that begins like it is somebody else's.
fn is_room(name: &str) -> bool {
    let added = name.strip_prefix(ROOM).map(|rest| rest.strip_prefix('-'));
    let random = |added: &str| added.len() == 6 && added.bytes().all(|b| b.is_ascii_alphanumeric());
    name == ROOM || added.flatten().is_some_and(random)
}

/// Text of somebody else within a message.
fn quoted(text: &str, most: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    printable(&line).chars().take(most).collect()
}
