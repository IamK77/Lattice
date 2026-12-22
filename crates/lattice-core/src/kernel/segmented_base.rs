//! Branches: a ledger whose history starts in another one.
//!
//! A branch stores only its own events. Its catalog names the ledger it was taken
//! from and the last event they share, and its numbering goes on from there. An
//! ancestor stays an ordinary ledger that may go on growing, or have branches of
//! its own; it must not be moved or deleted while it has any.

use std::path::Component;

use super::*;

#[cfg(test)]
#[path = "segmented_base_tests.rs"]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Base {
    /// The stream it was taken from
    stream: String,
    /// The ledger of that stream, relative to the branch's own directory, so that
    /// the two can be moved together.
    path: PathBuf,
    /// The last event they share
    through: u64,
    /// The prefix hash there, to notice another history in the same place
    digest: String,
    /// The name of the parent's note about this branch. It stays the same when
    /// the branch is moved. A copy gets another one when it is opened.
    pub(super) id: String,
}

impl Base {
    /// The number of the first event after the branch point.
    pub(super) fn first(&self) -> io::Result<u64> {
        // The id is also the name of a file.
        let id = !self.id.is_empty() && self.id.bytes().all(|byte| byte.is_ascii_hexdigit());
        let first = self
            .through
            .checked_add(1)
            .filter(|_| self.through > 0 && id);
        first.ok_or_else(|| invalid("impossible branch point"))
    }

    /// Where that ledger is, seen from the branch at `root`. The steps up are
    /// taken here, or they would add up over many levels to more than a path can
    /// hold.
    pub(super) fn place(&self, root: &Path) -> io::Result<PathBuf> {
        Ok(walk(root.canonicalize()?, &self.path))
    }
}

pub(super) fn walk(mut place: PathBuf, way: &Path) -> PathBuf {
    for step in way.components() {
        match step {
            Component::ParentDir => {
                place.pop();
            }
            step => place.push(step),
        }
    }
    place
}

/// Where a branch starts.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct BranchPoint {
    /// The stream it was taken from
    pub stream: String,
    /// The ledger of that stream
    pub path: PathBuf,
    /// The number of the last event they share
    pub through: u64,
}

fn hex(hash: [u8; 32]) -> String {
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// An id for a branch at this place that no other branch has.
pub(super) fn new_id(place: &Path) -> String {
    static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let nanos = since.map_or(0, |since| since.as_nanos());
    let seed = format!("{}:{nanos}:{count}:{}", std::process::id(), place.display());
    hex(Sha256::digest(seed).into())[..32].into()
}

/// How to get from a ledger at `from`, which is not there yet, to the one at `to`.
fn link(from: &Path, to: &Path) -> io::Result<PathBuf> {
    steps(&future(from)?, &to.canonicalize()?)
}

/// The full path of a ledger that is not there yet.
fn future(from: &Path) -> io::Result<PathBuf> {
    let refuse = || invalid(format!("{} cannot be a ledger", from.display()));
    let from = std::path::absolute(from)?;
    let name = from.file_name().ok_or_else(refuse)?;
    Ok(from.parent().ok_or_else(refuse)?.canonicalize()?.join(name))
}

pub(super) fn steps(from: &Path, to: &Path) -> io::Result<PathBuf> {
    let shared = from.components().zip(to.components());
    let shared = shared.take_while(|(a, b)| a == b).count();
    let up = from.components().skip(shared).map(|_| Component::ParentDir);
    Ok(up.chain(to.components().skip(shared)).collect())
}

impl Ledger {
    /// This ledger, then its ancestors up to the first.
    pub(super) fn levels(&self) -> impl Iterator<Item = &Self> {
        std::iter::successors(Some(self), |ledger| ledger.base.as_deref())
    }

    /// The number of the first event that is this ledger's own.
    pub(super) fn first(&self) -> u64 {
        self.catalog.segments[0].first
    }

    /// The level that holds this event.
    pub(super) fn owner(&self, seq: u64) -> &Self {
        let mut levels = self.levels();
        let owner = levels.find(|level| level.base.is_none() || seq >= level.first());
        owner.expect("the last level has no base")
    }

    /// The ledgers this one shares history with, nearest first: where each is,
    /// its stream, and the number of the last event it shares.
    pub fn ancestors(&self) -> Vec<(PathBuf, String, u64)> {
        let above = self.levels().skip(1);
        let name = |level: &Self| (level.root.clone(), level.stream().into(), level.count());
        above.map(name).collect()
    }

    pub fn branch_point(root: &Path) -> io::Result<Option<BranchPoint>> {
        let Some(base) = read_catalog(root)?.base else {
            return Ok(None);
        };
        Ok(Some(BranchPoint {
            path: base.place(root)?,
            stream: base.stream,
            through: base.through,
        }))
    }

    /// The ancestors of the ledger at `root`, nearest first, after checking what
    /// opening the branch checks. Takes no lock.
    pub fn ancestors_of(root: &Path) -> io::Result<Vec<(PathBuf, String, u64)>> {
        let base = Self::open_base(root, &read_catalog(root)?, false)?;
        Ok(base.map_or_else(Vec::new, |base| {
            let mut all = vec![(base.root.clone(), base.stream().into(), base.count())];
            all.extend(base.ancestors());
            all
        }))
    }

    /// Open the shared history of a branch, the oldest part first. Not recursive,
    /// because branches can be taken from branches many times over.
    pub(super) fn open_base(
        root: &Path,
        catalog: &Catalog,
        full: bool,
    ) -> io::Result<Option<Box<Self>>> {
        let mut parts: Vec<(PathBuf, Catalog, Base)> = Vec::new();
        let mut root = root.to_path_buf();
        let mut next = catalog.base.clone();
        while let Some(base) = next {
            let path = base.place(&root)?;
            let place = path.display();
            let catalog = read_catalog(&path).map_err(|error| {
                let what = format!("cannot read {place}, which this ledger branches from: {error}");
                io::Error::new(error.kind(), what)
            })?;
            // Strictly falling numbers also rule out a circle.
            let above = parts.last().map_or(u64::MAX, |(_, _, base)| base.through);
            if catalog.stream != base.stream
                || base.through >= above
                || base.through < catalog.segments[0].first
            {
                return Err(invalid(format!(
                    "{place} is not the ledger this one branches from"
                )));
            }
            next = catalog.base.clone();
            root.clone_from(&path);
            parts.push((path, catalog, base));
        }
        let mut below = None;
        for (path, catalog, base) in parts.into_iter().rev() {
            let part = Self::open_prefix(&path, catalog, below, base.through, full)?;
            if hex(part.prefix_hash) != base.digest {
                return Err(invalid(format!(
                    "{} no longer holds the history this ledger branches from",
                    path.display()
                )));
            }
            below = Some(Box::new(part));
        }
        Ok(below)
    }

    /// The events of one ledger up to `through`.
    fn open_prefix(
        root: &Path,
        mut catalog: Catalog,
        base: Option<Box<Self>>,
        through: u64,
        full: bool,
    ) -> io::Result<Self> {
        catalog.segments.retain(|segment| segment.first <= through);
        let mode = OpenMode::Prefix(through);
        Self::open_catalog(root, catalog, None, base, u64::MAX, mode, full)?.cut(through)
    }

    /// Leave out everything after this event of its own.
    fn cut(self, through: u64) -> io::Result<Self> {
        let mut ledger = self;
        let last = ledger.own_record_at(through)?.ok_or_else(|| {
            let (place, count) = (ledger.root.display(), ledger.count());
            invalid(format!(
                "{place} ends at event {count}, before event {through}"
            ))
        })?;
        let segments = &mut ledger.catalog.segments;
        segments.retain(|segment| segment.first <= through);
        // The last segment may be sealed by now and go on beyond the branch point.
        ledger.prefix_hash = ledger.own_prefix_digest(through)?;
        ledger.next_seq = through + 1;
        let shared = |record: &IndexRecord| record.header.seq <= through;
        let count = ledger.active_index.partition_point(shared);
        for record in ledger.active_index.drain(count..) {
            ledger.active_locations.remove(&record.header.id);
        }
        // So it counts like an unsealed one, with the bytes up to that point.
        ledger.active_bytes = last.location.offset + last.location.bytes as u64 + 1;
        let segment = ledger.catalog.segments.last_mut();
        if let Some(seal) = segment.and_then(|segment| segment.seal.as_mut()) {
            seal.bytes = 0;
        }
        Ok(ledger)
    }

    /// Start a branch: a new ledger at `root` for `stream` that shares the
    /// history of the ledger at `parent` up to `through`. It is there either
    /// complete or not at all. The ledger that holds the event gets a note that
    /// it has this branch; its history does not change.
    pub fn fork(
        parent: &Path,
        through: u64,
        root: &Path,
        stream: &str,
        limit: u64,
    ) -> io::Result<()> {
        let refuse = |problem: String| io::Error::new(io::ErrorKind::InvalidInput, problem);
        if root.symlink_metadata().is_ok() {
            let problem = format!("{} already exists", root.display());
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, problem));
        }
        let Some(home) = root.parent().filter(|_| root.file_name().is_some()) else {
            return Err(refuse(format!("{} cannot be a ledger", root.display())));
        };
        if through == 0 {
            return Err(refuse("a branch has to share at least one event".into()));
        }
        // Every ancestor is checked first, also those that a branch from an
        // early event will not need.
        let catalog = read_catalog(parent)?;
        let base = Self::open_base(parent, &catalog, false)?;
        let above = base.iter().flat_map(|base| base.levels());
        let taken = above.map(Self::stream).any(|other| other == stream);
        if taken || catalog.stream == stream {
            return Err(refuse(format!(
                "a branch cannot have the stream id of its ancestor: {stream}"
            )));
        }
        // It is taken from the ledger that holds the event, which can be an
        // ancestor of the one asked for.
        let mut shared = match base {
            Some(base) if through <= base.count() => base,
            base => {
                // What comes later may be damaged. That is a reason to branch.
                let mut catalog = catalog;
                catalog.segments.retain(|segment| segment.first <= through);
                let mode = OpenMode::Prefix(through);
                Box::new(Self::open_catalog(
                    parent,
                    catalog,
                    None,
                    base,
                    u64::MAX,
                    mode,
                    false,
                )?)
            }
        };
        if through > shared.count() {
            let (place, count) = (parent.display(), shared.count());
            return Err(refuse(format!(
                "{place} ends at event {count}, before event {through}"
            )));
        }
        while through < shared.first() {
            shared = shared.base.take().expect("somebody holds every event");
        }
        let shared = shared.cut(through)?;
        let holder = shared.root.canonicalize()?;
        let id = new_id(root);
        let link = Base {
            stream: shared.stream().into(),
            path: link(root, &shared.root)?,
            through,
            digest: hex(shared.prefix_hash),
            id: id.clone(),
        };
        // Built beside its place and then moved there. What a crash leaves
        // behind is never taken for a ledger.
        let home = match home.as_os_str().is_empty() {
            true => Path::new("."),
            false => home,
        };
        let workshop = tempfile::Builder::new()
            .prefix(".lattice-fork-")
            .tempdir_in(home)?;
        let draft = workshop.path().join("ledger");
        drop(Self::create_on(
            &draft,
            stream,
            limit,
            Some((link, Box::new(shared))),
        )?);
        // Noted first: a note without a branch does no harm, but a branch
        // without a note would not protect its parent.
        let _guard = notes::Guard::starting(&holder)?;
        notes::announce(&holder, &id, &future(root)?)?;
        let placed = (|| {
            #[cfg(test)]
            tests::before_publishing()?;
            fs::rename(&draft, root)?;
            sync_directory(home).inspect_err(|_| {
                // It may not survive a crash, so the caller must not count on it.
                let _ = fs::remove_dir_all(root);
            })
        })();
        match placed {
            // If this fails, the note is not lost, and the branch corrects it
            // when it is opened.
            Ok(()) => drop(notes::confirm(&holder, &id)),
            // Unless it is there and could not be taken away again.
            Err(_) if draft.exists() || !root.exists() => notes::withdraw(&holder, &id),
            Err(_) => {}
        }
        placed
    }
}
