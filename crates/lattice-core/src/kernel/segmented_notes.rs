//! Which ledgers branch from this one, and deleting one that has none.
//!
//! A branch names its parent, but nothing in the parent's own files leads the
//! other way. So a parent keeps a note for each branch, in `branches/`, under
//! the branch's id. Deleting a ledger destroys the history of all its branches.
//! Therefore nothing is guessed here: a note that does not lead to its branch is
//! an error, even if that branch was probably deleted.

use super::*;

const LOCK: &str = ".lock";
const DESK: &str = ".desk";
/// A file that is still being written
const DRAFT: &str = ".draft-";
/// Written before the branch is in its place. Only such a note may lead nowhere,
/// because a crash can leave it behind.
const PENDING: &str = ".pending-";

fn refuse(problem: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, problem)
}

fn directory(root: &Path) -> PathBuf {
    root.join("branches")
}

/// `how` as for flock. Waits, unless it says otherwise.
fn flock(file: &File, how: i32) -> io::Result<()> {
    while unsafe { libc::flock(file.as_raw_fd(), how) } != 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
    Ok(())
}

/// Keeps starting a branch and deleting its parent apart, in all processes.
#[derive(Debug)]
pub(super) struct Guard(File);

impl Guard {
    /// Held while a branch from `root` is being put in place.
    pub(super) fn starting(root: &Path) -> io::Result<Self> {
        Self::take(root, libc::LOCK_SH | libc::LOCK_NB)
    }

    fn take(root: &Path, how: i32) -> io::Result<Self> {
        let notes = directory(root);
        match fs::create_dir(&notes) {
            // Or the first note could be lost with the directory it is in.
            Ok(()) => sync_directory(root)?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(notes.join(LOCK))?;
        flock(&file, how).map_err(|error| {
            let problem = format!(
                "{} is just being deleted, or a branch of it started: {error}",
                root.display()
            );
            io::Error::new(error.kind(), problem)
        })?;
        // It may have been deleted, or replaced, before the lock was taken.
        let (held, there) = (file.metadata()?, notes.join(LOCK).metadata()?);
        if (held.dev(), held.ino()) != (there.dev(), there.ino()) {
            return Err(refuse(format!("{} was just replaced", root.display())));
        }
        Ok(Self(file))
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        // A concurrently started process may still share the descriptor.
        unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
    }
}

/// Held while the notes in a ledger are compared with what they lead to and
/// changed, so that two copies of a branch cannot both take the same one. Nobody
/// waits for anything else while holding it.
struct Desk {
    file: File,
    _guard: Guard,
}

impl Desk {
    fn take(root: &Path) -> io::Result<Self> {
        Self::behind(Guard::starting(root)?, root)
    }

    fn behind(guard: Guard, root: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(directory(root).join(DESK))?;
        flock(&file, libc::LOCK_EX)?;
        Ok(Self {
            file,
            _guard: guard,
        })
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
    }
}

/// The way to one branch, as its parent keeps it.
struct Note {
    file: PathBuf,
    /// The id of the branch
    id: String,
    /// Where it leads
    branch: PathBuf,
    pending: bool,
}

fn write(root: &Path, name: &str, branch: &Path) -> io::Result<()> {
    let notes = directory(root);
    let mut builder = tempfile::Builder::new();
    let mut file = builder.prefix(DRAFT).tempfile_in(&notes)?;
    serde_json::to_writer(&mut file, &steps(root, branch)?)?;
    file.as_file().sync_all()?;
    let place = notes.join(name);
    file.persist(place).map_err(|error| error.error)?;
    sync_directory(&notes)
}

/// Note a branch that is about to be put in its place. `root` and `branch` are
/// resolved paths.
pub(super) fn announce(root: &Path, id: &str, branch: &Path) -> io::Result<()> {
    write(root, &format!("{PENDING}{id}"), branch)
}

/// It is there now. Until this is done, the note protects its parent as well.
pub(super) fn confirm(root: &Path, id: &str) -> io::Result<()> {
    let _desk = Desk::take(root)?;
    settle(root, id)
}

fn settle(root: &Path, id: &str) -> io::Result<()> {
    let notes = directory(root);
    fs::rename(notes.join(format!("{PENDING}{id}")), notes.join(id))?;
    sync_directory(&notes)
}

/// It is not there after all.
pub(super) fn withdraw(root: &Path, id: &str) {
    let _ = fs::remove_file(directory(root).join(format!("{PENDING}{id}")));
}

/// Where this note in the ledger at the resolved path `root` leads.
fn destination(root: &Path, file: &Path) -> io::Result<PathBuf> {
    let way: PathBuf = serde_json::from_slice(&fs::read(file)?).map_err(|error| {
        invalid(format!(
            "{} is damaged: {error}. Open every branch of this ledger once, then \
             delete that file",
            file.display()
        ))
    })?;
    Ok(walk(root.to_path_buf(), &way))
}

/// The notes in the ledger at the resolved path `root`.
fn read(root: &Path) -> io::Result<Vec<Note>> {
    let notes = match fs::read_dir(directory(root)) {
        Ok(notes) => notes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut found = Vec::new();
    for note in notes {
        let file = note?.path();
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        if name == LOCK || name == DESK || name.starts_with(DRAFT) {
            continue;
        }
        let plain = name.strip_prefix(PENDING);
        found.push(Note {
            branch: destination(root, &file)?,
            id: plain.unwrap_or(&name).into(),
            pending: plain.is_some(),
            file,
        });
    }
    Ok(found)
}

/// Whether both lead to the same directory, however they are written.
fn same(a: &Path, b: &Path) -> bool {
    let id = |path: &Path| path.metadata().map(|meta| (meta.dev(), meta.ino()));
    matches!((id(a), id(b)), (Ok(a), Ok(b)) if a == b)
}

/// Whether the ledger at `place` is the branch with this id, taken directly from
/// the one at `root`. One that is there but cannot be read counts, because it may
/// be repaired.
fn is_branch(place: &Path, id: &str, root: &Path) -> io::Result<bool> {
    let base = match read_catalog(place) {
        Ok(catalog) => catalog.base,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Ok(true),
    };
    let Some(base) = base.filter(|base| base.id == id) else {
        return Ok(false);
    };
    // Through links, too.
    match base.place(place)?.canonicalize() {
        Ok(parent) => Ok(same(&parent, root)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

impl Ledger {
    /// The ledgers that branch directly from this one.
    pub fn branches(root: &Path) -> io::Result<Vec<PathBuf>> {
        let root = root.canonicalize()?;
        read_catalog(&root)?;
        let mut found = std::collections::BTreeSet::new();
        for note in read(&root)? {
            if is_branch(&note.branch, &note.id, &root)? {
                found.insert(note.branch.canonicalize()?);
            } else if !note.pending {
                return Err(invalid(format!(
                    "{} may have a branch, but it is not at {}. If it was moved, open it \
                     once. If it was deleted, or this ledger is itself a copy, delete the \
                     note {}",
                    root.display(),
                    note.branch.display(),
                    note.file.display()
                )));
            }
        }
        Ok(found.into_iter().collect())
    }

    /// Correct this branch's note if it was moved, and give it an id and a note of
    /// its own if it is a copy of another one. Needs the writer lock.
    pub(super) fn renew_note(&mut self) -> io::Result<()> {
        let Some(base) = &self.catalog.base else {
            return Ok(());
        };
        let here = self.root.canonicalize()?;
        let parent = base.place(&here)?.canonicalize()?;
        let notes = directory(&parent);
        let id = base.id.clone();
        let is_here = |id: &str| {
            let place = destination(&parent, &notes.join(id));
            place.is_ok_and(|place| same(&place, &here))
        };
        if is_here(&id) {
            return Ok(());
        }
        // It waits even for an attempt to delete the parent. That may well be
        // refused, and then this branch has to be known. Only a branch waits for
        // its parent, never the other way round.
        let guard = Guard::take(&parent, libc::LOCK_SH)?;
        let _desk = Desk::behind(guard, &parent)?;
        // Whatever is not certain belongs to another branch.
        let taken = [id.clone(), format!("{PENDING}{id}")].iter().any(|name| {
            match destination(&parent, &notes.join(name)) {
                Ok(other) => {
                    !same(&other, &here) && is_branch(&other, &id, &parent).unwrap_or(true)
                }
                Err(error) => error.kind() != io::ErrorKind::NotFound,
            }
        });
        if !taken {
            write(&parent, &id, &here)?;
            withdraw(&parent, &id);
            return Ok(());
        }
        let id = new_id(&here);
        let mut catalog = self.catalog.clone();
        catalog.base.as_mut().expect("checked above").id = id.clone();
        announce(&parent, &id, &here)?;
        prepare_catalog(&here, &catalog)?;
        // Even if this fails halfway, the old id must not be written again.
        self.catalog = catalog;
        publish_catalog(&here)?;
        settle(&parent, &id)
    }

    /// Delete a ledger that nobody has open and nothing branches from.
    pub fn remove(root: &Path) -> io::Result<()> {
        let place = root.display();
        if !root.symlink_metadata()?.is_dir() {
            return Err(refuse(format!("{place} is a link or no segmented ledger")));
        }
        let here = root.canonicalize()?;
        let catalog = read_catalog(&here)?;
        let _lease = lock(&here).map_err(|error| {
            let problem = format!("{place} cannot be deleted while it is open: {error}");
            io::Error::new(error.kind(), problem)
        })?;
        let guard = Guard::take(&here, libc::LOCK_EX | libc::LOCK_NB)?;
        if let Some(branch) = Self::branches(&here)?.first() {
            let branch = branch.display();
            return Err(refuse(format!("{branch} branches from {place}")));
        }
        // Its own notes, looked up while it is still in its place. No copy can
        // take them over until this is done.
        let parent = catalog.base.and_then(|base| {
            let parent = base.place(&here).ok()?.canonicalize().ok()?;
            // Moved to where its deleted parent was, it leads to itself.
            (!same(&parent, &here)).then_some((parent, base.id))
        });
        let desk = parent.as_ref().map(|(parent, _)| Desk::take(parent));
        let desk = desk.transpose();
        if let Err(busy) = &desk {
            // Nothing is deleted yet, and it can be tried again.
            if busy.kind() == io::ErrorKind::WouldBlock {
                return Err(io::Error::new(busy.kind(), busy.to_string()));
            }
        }
        let files = parent.iter().flat_map(|(parent, id)| {
            let files = [id.clone(), format!("{PENDING}{id}")];
            files.map(|name| (parent, directory(parent).join(name)))
        });
        let own = files.filter(|(parent, file)| {
            destination(parent, file).is_ok_and(|place| same(&place, &here))
        });
        let own: Vec<PathBuf> = own.map(|(_, file)| file).collect();
        let home = here
            .parent()
            .ok_or_else(|| refuse(format!("{place} is no ledger")))?;
        // Out of the way in one step, so that no half of it is ever found.
        let bin = tempfile::Builder::new()
            .prefix(".lattice-removed-")
            .tempdir_in(home)?;
        let away = bin.path().join("ledger");
        fs::rename(&here, &away)?;
        if let Err(error) = sync_directory(home) {
            // Undone rather than half certain.
            if let Err(undo) = fs::rename(&away, &here) {
                // Something else may be in its place by now.
                let kept = bin.keep();
                return Err(io::Error::other(format!(
                    "{place} could not be deleted ({error}) and not be put back \
                     ({undo}). It is in {}",
                    kept.display()
                )));
            }
            return Err(error);
        }
        drop(guard);
        let deleted = bin.close();
        for note in own {
            // Without the desk, a copy might be taking it over just now.
            let gone = match &desk {
                Ok(_) => fs::remove_file(&note),
                Err(error) => Err(io::Error::new(error.kind(), error.to_string())),
            };
            gone.map_err(|error| {
                let problem = format!(
                    "{place} is deleted, but its note is not. Delete {}: {error}",
                    note.display()
                );
                io::Error::new(error.kind(), problem)
            })?;
        }
        deleted
    }
}
