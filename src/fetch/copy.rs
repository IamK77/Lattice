//! Copying a folder that somebody else filled.

use std::fs::{DirEntry, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use super::{failed, quoted, FetchError, ROOM};

/// How much a source may hold.
pub(crate) struct Most {
    /// Files and folders, those included that are not copied
    pub entries: usize,
    pub bytes: u64,
    /// In one file
    pub file: u64,
}

pub(crate) const MOST: Most = Most {
    entries: 10_000,
    bytes: 100 << 20,
    file: 100 << 20,
};

/// What Python and the Finder put beside the files that they touch. None of it
/// belongs to the work.
const BYPRODUCTS: [&str; 2] = ["__pycache__", ".DS_Store"];

pub(crate) fn is_byproduct(name: &std::ffi::OsStr) -> bool {
    BYPRODUCTS.iter().any(|known| name == *known)
}

/// The same in any letter case. To a disk that ignores it, `__PYCACHE__` in a
/// source is the cache, and what is in there runs in place of the scripts.
pub(crate) fn may_be_byproduct(name: &std::ffi::OsStr) -> bool {
    BYPRODUCTS
        .iter()
        .any(|known| name.eq_ignore_ascii_case(known))
}

const DEPTH: usize = 32;

/// So many of the names that were left out are told
const NAMED: usize = 5;

pub(super) type GoOn<'a> = &'a dyn Fn() -> Result<(), FetchError>;

/// The beginning of a file that Git LFS keeps elsewhere. Its own programs would
/// fetch it, and they are among the settings that git does not get.
const POINTER: &[u8] = b"version https://git-lfs.github.com/spec/v1";

/// Copy the regular files in `from` to `to`, a new folder. Says what it left
/// out: links, which could smuggle in files from elsewhere, and what is no
/// file, such as a pipe, where reading may never end. Git's own folder is left
/// out without a word. It is no part of the work, and can hold a password.
/// Also says what is not there to be copied: files in Git LFS, and submodules
/// that nobody fetched.
/// `room` is where the fetch works, which may be within `from`.
pub(super) fn folder(
    from: &Path,
    to: &Path,
    room: &Path,
    most: &Most,
    go_on: GoOn,
) -> Result<Option<String>, FetchError> {
    let mut copy = Copy {
        from,
        room,
        most,
        go_on,
        entries: 0,
        bytes: 0,
        left_out: Vec::new(),
        pointers: Vec::new(),
        empty: Vec::new(),
    };
    copy.all_in(from, to, 0)?;
    Ok(copy.told())
}

struct Copy<'a> {
    from: &'a Path,
    room: &'a Path,
    most: &'a Most,
    go_on: GoOn<'a>,
    entries: usize,
    bytes: u64,
    left_out: Vec<PathBuf>,
    pointers: Vec<PathBuf>,
    /// Folders with nothing in them
    empty: Vec<PathBuf>,
}

impl Copy<'_> {
    fn all_in(&mut self, from: &Path, to: &Path, depth: usize) -> Result<(), FetchError> {
        if depth > DEPTH {
            return Err(failed(format!(
                "the source has more than {DEPTH} folders within each other"
            )));
        }
        std::fs::create_dir(to).map_err(broken)?;
        let mut empty = true;
        for entry in std::fs::read_dir(from).map_err(broken)? {
            (self.go_on)()?;
            let entry = entry.map_err(broken)?;
            empty &= entry.file_name() == ".git";
            self.entries += 1;
            if self.entries > self.most.entries {
                return Err(failed(format!(
                    "the source has more than {} files and folders",
                    self.most.entries
                )));
            }
            self.one(&entry, &to.join(entry.file_name()), depth)?;
        }
        if empty {
            self.empty.push(from.to_path_buf());
        }
        Ok(())
    }

    /// The empty folders that a submodule belongs in.
    fn submodules(&self) -> Vec<PathBuf> {
        let list = open(&self.from.join(".gitmodules"), true).ok().flatten();
        let mut text = String::new();
        // One that is longer, or no text, is read as far as it goes
        let _ = list.map(|list| list.take(1 << 20).read_to_string(&mut text));
        let named: Vec<&str> = text
            .lines()
            .filter_map(|line| {
                line.trim()
                    .strip_prefix("path")?
                    .trim_start()
                    .strip_prefix('=')
            })
            .map(str::trim)
            .collect();
        let is_named = |folder: &&PathBuf| {
            let folder = folder.strip_prefix(self.from).unwrap_or(folder);
            named.iter().any(|name| Path::new(name) == folder)
        };
        self.empty.iter().filter(is_named).cloned().collect()
    }

    fn one(&mut self, entry: &DirEntry, to: &Path, depth: usize) -> Result<(), FetchError> {
        let (from, name) = (entry.path(), entry.file_name());
        let kind = entry.file_type().map_err(broken)?;
        if name.eq_ignore_ascii_case(".git") || may_be_byproduct(&name) {
            return Ok(());
        }
        if kind.is_dir() {
            if name.to_string_lossy().starts_with(ROOM)
                && from.canonicalize().is_ok_and(|from| from == self.room)
            {
                return Ok(());
            }
            return self.all_in(&from, to, depth + 1);
        }
        match open(&from, kind.is_file()).map_err(broken)? {
            Some(file) => {
                if self.file(file, to)? {
                    self.pointers.push(from);
                }
                Ok(())
            }
            None => {
                self.left_out.push(from);
                Ok(())
            }
        }
    }

    /// Whether this is a file that only points to the real one.
    fn file(&mut self, mut from: File, to: &Path) -> Result<bool, FetchError> {
        let mut beginning = Vec::new();
        let length = POINTER.len() as u64;
        (&mut from)
            .take(length)
            .read_to_end(&mut beginning)
            .map_err(broken)?;
        let mut from = beginning.as_slice().chain(from);
        let mut new = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(to)
            .map_err(broken)?;
        let mut size = 0;
        // By portions, so that a file that takes long can be given up
        loop {
            (self.go_on)()?;
            let copied = io::copy(&mut (&mut from).take(1 << 20), &mut new).map_err(broken)?;
            if copied == 0 {
                break;
            }
            size += copied;
            if size > self.most.file {
                return Err(failed(format!(
                    "a file in it is larger than {} MiB",
                    self.most.file >> 20
                )));
            }
            self.bytes += copied;
            if self.bytes > self.most.bytes {
                return Err(failed(format!(
                    "the source is larger than {} MiB",
                    self.most.bytes >> 20
                )));
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Without the bits that let a program run as somebody else
            let mode = from
                .get_ref()
                .1
                .metadata()
                .map_err(broken)?
                .permissions()
                .mode()
                & 0o777;
            new.set_permissions(PermissionsExt::from_mode(mode))
                .map_err(broken)?;
        }
        Ok(beginning == POINTER)
    }

    fn told(&self) -> Option<String> {
        let mut told = Vec::new();
        for (what, paths) in [
            (
                "left out, because they are links or no regular files",
                &self.left_out,
            ),
            (
                "here only as pointers, because the files are in Git LFS",
                &self.pointers,
            ),
            (
                "empty, because submodules are not fetched",
                &self.submodules(),
            ),
        ] {
            let more = paths.len().checked_sub(NAMED).filter(|n| *n > 0);
            let mut names: Vec<_> = paths
                .iter()
                .take(NAMED)
                .map(|path| path.strip_prefix(self.from).unwrap_or(path))
                .map(|path| quoted(&path.display().to_string(), 100))
                .collect();
            names.extend(more.map(|n| format!("{n} more")));
            if !names.is_empty() {
                told.push(format!("{what}: {}", names.join(", ")));
            }
        }
        (!told.is_empty()).then(|| told.join("; "))
    }
}

/// The folder at `path` in `root`, which somebody else filled. No part of the
/// way may be a link, since that could lead out of it, or Git's own folder.
pub(super) fn within(root: &Path, path: &Path) -> Result<PathBuf, String> {
    let shown = || quoted(&path.display().to_string(), 200);
    let mut place = root.to_path_buf();
    for part in path.components() {
        let name = match part {
            std::path::Component::Normal(name) => name,
            std::path::Component::CurDir => continue,
            _ => return Err(format!("{} is no path within the source", shown())),
        };
        place.push(name);
        let is_folder = place.symlink_metadata().is_ok_and(|about| about.is_dir());
        if !is_folder || name.eq_ignore_ascii_case(".git") {
            return Err(format!("the source has no folder {}", shown()));
        }
    }
    Ok(place)
}

/// See [`super::Obtained::folders_with`].
pub(super) fn folders_with(
    root: &Path,
    file: &str,
    most: usize,
    go_on: GoOn,
) -> Result<Vec<PathBuf>, FetchError> {
    let (mut found, mut looked) = (Vec::new(), 0);
    let mut ahead = std::collections::VecDeque::from([(root.to_path_buf(), 0)]);
    while let Some((folder, depth)) = ahead.pop_front() {
        go_on()?;
        if folder
            .join(file)
            .symlink_metadata()
            .is_ok_and(|about| about.is_file())
        {
            found.push(folder.strip_prefix(root).unwrap_or(&folder).to_path_buf());
        }
        looked += 1;
        if found.len() >= most || looked > MOST.entries || depth == DEPTH {
            break;
        }
        let entries = std::fs::read_dir(&folder).into_iter().flatten().flatten();
        let mut below: Vec<PathBuf> = entries
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter(|entry| !entry.file_name().eq_ignore_ascii_case(".git"))
            .map(|entry| entry.path())
            .collect();
        below.sort();
        ahead.extend(below.into_iter().map(|below| (below, depth + 1)));
    }
    Ok(found)
}

fn broken(error: io::Error) -> FetchError {
    failed(format!("copy failed: {error}"))
}

/// The file, if it is a regular one. Asked of what was opened, because the
/// folder may change under us, and without waiting for the other end of a pipe.
pub(super) fn open(path: &Path, expected: bool) -> io::Result<Option<File>> {
    if !expected {
        return Ok(None);
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    Ok(file.metadata()?.is_file().then_some(file))
}

/// Whether a folder that is being filled holds more than this by now.
pub(super) fn exceeds(folder: &Path, most: &Most) -> bool {
    let (mut seen, mut size) = (0, 0);
    let mut ahead = vec![folder.to_path_buf()];
    while let Some(folder) = ahead.pop() {
        // What is gone again when we look does not count
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let Ok(about) = entry.metadata() else {
                continue;
            };
            seen += 1;
            size += about.len();
            if seen > most.entries || size > most.bytes {
                return true;
            }
            if about.is_dir() {
                ahead.push(entry.path());
            }
        }
    }
    false
}
