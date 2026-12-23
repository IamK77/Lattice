//! Where a path leads, and whether that is inside a directory.
//!
//! Every tool that keeps to a place on disk asks here, because the spelling of
//! a path does not answer it: a link may lead anywhere, also one whose target
//! does not exist yet.

use std::ffi::OsString;
use std::path::{Component as Part, Path, PathBuf};

/// Links followed before a path counts as a loop, as in the kernel's own limit.
const MAX_LINKS: usize = 40;

/// Where `asked` leads, if that is in `root` or in one of `also`. A relative
/// path starts at the root.
///
/// The answer has no links left, so it is what to open. Something that changes
/// the directories in between can still get past this: it is a check on what
/// the model asks for, not a sandbox.
pub(super) fn resolve(root: &Path, also: &[PathBuf], asked: &str) -> Result<PathBuf, String> {
    if !root.is_dir() {
        return Err(format!(
            "the tool root {} is not a directory",
            root.display()
        ));
    }
    let place = Walk::along(&root.join(asked))?.end;
    let holds = |directory: &Path| {
        Walk::along(directory).is_ok_and(|directory| within(&place, &directory.end))
    };
    if holds(root) || also.iter().any(|directory| holds(directory)) {
        return Ok(place);
    }
    Err(format!("the path leads outside {}", root.display()))
}

/// The files that came with the work at hand: those of a repository, or of one
/// directory outside any.
pub(super) struct Project(PathBuf);

impl Project {
    /// The repository `dir` is in, or `dir` itself when it is in none. A
    /// repository kept in the home directory itself does not make everything
    /// below it one project. `dir` has to be free of links.
    pub fn around(dir: &Path) -> Self {
        let home = std::env::var_os("HOME").and_then(|home| Path::new(&home).canonicalize().ok());
        let root = dir
            .ancestors()
            .take_while(|above| Some(*above) != home.as_deref())
            .find(|above| above.join(".git").exists());
        Self(root.unwrap_or(dir).to_path_buf())
    }

    /// Whether the file at this place, links followed, is one of them.
    pub fn owns(&self, real: &Path) -> bool {
        real.strip_prefix(&self.0).is_ok_and(|within| {
            // Git's own directory can hold a credential for the remote
            !within.iter().any(|part| part.eq_ignore_ascii_case(".git"))
        })
    }

    /// Whether `directory`, seen from `here`, is a name in the project,
    /// wherever it leads.
    pub fn names(&self, here: &Path, directory: &Path) -> bool {
        let mut named = here.to_path_buf();
        for part in directory.components() {
            match part {
                Part::ParentDir => {
                    named.pop();
                }
                Part::CurDir => {}
                part => named.push(part),
            }
        }
        named.ancestors().any(|above| {
            above
                .canonicalize()
                .is_ok_and(|real| real.starts_with(&self.0))
        })
    }
}

/// Whether `path` is `directory` or below it. Both have to be ends of a [`Walk`].
pub(super) fn within(path: &Path, directory: &Path) -> bool {
    path.ancestors().any(|above| same(above, directory))
}

/// Whether the last part of a step on a [`Walk`] is this name to the volume,
/// which may ignore letter case and more. A link is judged by its own name, not
/// by that of the place it leads to.
pub(super) fn is_named(step: &Path, name: &str) -> bool {
    let Some(own) = step.file_name() else {
        return false;
    };
    if folded(own) == folded(name.as_ref()) {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let entry = |path: &Path| {
            let entry = std::fs::symlink_metadata(path).ok()?;
            Some((entry.dev(), entry.ino()))
        };
        entry(step).is_some_and(|step_s| Some(step_s) == entry(&step.with_file_name(name)))
    }
    #[cfg(not(unix))]
    false
}

/// A name without what some volume leaves out of account: letter case, and on
/// HFS+ a number of characters that are not visible.
fn folded(name: &std::ffi::OsStr) -> String {
    let seen = name.to_string_lossy().replace(
        |c: char| {
            matches!(c, '\u{200c}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                | '\u{206a}'..='\u{206f}' | '\u{feff}')
        },
        "",
    );
    // Both ways, because some letters have only one of the two
    seen.to_uppercase().to_lowercase()
}

/// One place on disk under two spellings. What exists is compared by identity:
/// a volume may ignore letter case, or offer the same directory under several
/// paths. What does not exist yet has only its name, in a place that may.
fn same(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (std::fs::metadata(a), std::fs::metadata(b)) {
            (Ok(a), Ok(b)) => return (a.dev(), a.ino()) == (b.dev(), b.ino()),
            (Err(_), Err(_)) => {}
            _ => return false,
        }
    }
    let folded = |path: &Path| path.file_name().map(folded);
    match (a.parent(), b.parent()) {
        (Some(above_a), Some(above_b)) => folded(a) == folded(b) && same(above_a, above_b),
        _ => a == b,
    }
}

/// The way to where a write to a path would land, every link followed.
///
/// `canonicalize` answers only for what exists, and a write creates what does
/// not: the file, its missing parents, and the target of a dangling link.
pub(super) struct Walk {
    /// Every place passed on the way, links included, the end last
    pub(super) steps: Vec<PathBuf>,
    pub(super) end: PathBuf,
}

impl Walk {
    pub(super) fn along(path: &Path) -> Result<Self, String> {
        let mut ahead = parts(path);
        if path.is_relative() {
            let start = std::env::current_dir()
                .map_err(|e| format!("the working directory is unavailable: {e}"))?;
            ahead.extend(parts(&start));
        }
        let mut steps = Vec::new();
        let mut real = PathBuf::new();
        let mut links = 0;
        while let Some(part) = ahead.pop() {
            match Path::new(&part).components().next() {
                None | Some(Part::CurDir) => {}
                Some(Part::ParentDir) => {
                    real.pop();
                }
                Some(Part::Normal(name)) => {
                    let next = real.join(name);
                    if by_number(&next) {
                        return Err("the path names a file by its number, not its place".into());
                    }
                    steps.push(next.clone());
                    match std::fs::read_link(&next) {
                        Ok(target) => {
                            links += 1;
                            if links > MAX_LINKS {
                                return Err("too many links in the path".to_string());
                            }
                            ahead.extend(parts(&target));
                        }
                        Err(_) => real = next,
                    }
                }
                // A root replaces what came before it, as in the system's own walk
                Some(Part::RootDir | Part::Prefix(_)) => real.push(&part),
            }
        }
        Ok(Self { steps, end: real })
    }
}

/// macOS opens a file by descriptor or by inode under these names, and gives no
/// link to follow. An open ledger is reachable that way. Linux has links there.
fn by_number(path: &Path) -> bool {
    cfg!(target_os = "macos")
        && (path.file_name().is_some_and(|name| name == ".vol") || same(path, Path::new("/dev/fd")))
}

/// The parts of a path, last first, so the next one to walk is popped.
fn parts(path: &Path) -> Vec<OsString> {
    path.components()
        .rev()
        .map(|part| part.as_os_str().to_owned())
        .collect()
}
