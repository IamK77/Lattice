//! Lattice's own settings, as the file tools see them: readable, not writable.
//!
//! These files decide what a later call, or the next start, may do without
//! asking: permanent grants, installed components, where a model key is sent.
//! `Write` and `Edit` do not ask, so they leave these files alone. This is not
//! a sandbox: `Run` can still change them, and asks first by default.

use std::ffi::OsString;
use std::path::{Component as Part, Path, PathBuf};

/// Links followed before a path counts as a loop, as in the kernel's own limit.
const MAX_LINKS: usize = 40;

/// What decides later behaviour in the settings directory. Any of these may be
/// a link to where the person really keeps it, with their dotfiles for example.
const ENTRIES: &[&str] = &[
    "trust.json",
    "assembly.json",
    "models.json",
    "preferences.json",
    "prompts",
    "components",
    "workshop",
    "drivers",
    "expert-definitions",
    "expert-activations",
];

/// Whether writing to `path` would change one of Lattice's own settings.
pub fn holds(path: &Path) -> Result<bool, String> {
    let home = std::env::var_os("HOME").unwrap_or_else(|| ".".into());
    let directory = PathBuf::from(home).join(".lattice");
    let selected = [
        "LATTICE_MODELS",
        "LATTICE_PREFERENCES",
        "LATTICE_OVERLAY",
        "LATTICE_ASSEMBLY",
    ]
    .into_iter()
    .filter_map(std::env::var_os)
    .filter(|path| !path.is_empty())
    .map(PathBuf::from);
    holds_among(path, &directory, selected)
}

fn holds_among(
    path: &Path,
    directory: &Path,
    selected: impl Iterator<Item = PathBuf>,
) -> Result<bool, String> {
    let walk = Walk::along(path)?;
    let directory = Walk::along(directory)?.end;
    // Passing through the directory is enough: a settings file that is a link
    // still is the settings file, wherever it leads
    if walk.steps.iter().any(|step| within(step, &directory)) {
        return Ok(true);
    }
    // One that leads nowhere names no file to protect
    Ok(ENTRIES
        .iter()
        .map(|name| directory.join(name))
        .chain(selected)
        .filter_map(|kept| Walk::along(&kept).ok())
        .any(|kept| within(&walk.end, &kept.end)))
}

fn within(path: &Path, directory: &Path) -> bool {
    path.ancestors().any(|above| same(above, directory))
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
    let folded = |path: &Path| {
        let name = path.file_name()?.to_string_lossy().into_owned();
        // Both ways, because some letters have only one of the two
        Some(name.to_uppercase().to_lowercase())
    };
    match (a.parent(), b.parent()) {
        (Some(above_a), Some(above_b)) => folded(a) == folded(b) && same(above_a, above_b),
        _ => a == b,
    }
}

/// The way to where a write to a path would land, every link followed.
///
/// `canonicalize` answers only for what exists, and a write creates what does
/// not: the file, its missing parents, and the target of a dangling link.
struct Walk {
    /// Every place passed on the way, links included, the end last
    steps: Vec<PathBuf>,
    end: PathBuf,
}

impl Walk {
    fn along(path: &Path) -> Result<Self, String> {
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    struct Place {
        root: tempfile::TempDir,
    }

    impl Place {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(root.path().join("home/.lattice")).unwrap();
            std::fs::create_dir_all(root.path().join("project/src")).unwrap();
            Self { root }
        }

        fn at(&self, path: &str) -> PathBuf {
            self.root.path().join(path)
        }

        fn holds(&self, path: &str) -> bool {
            holds_among(
                &self.at(path),
                &self.at("home/.lattice"),
                [self.at("elsewhere/models.json")].into_iter(),
            )
            .unwrap()
        }
    }

    #[test]
    fn every_spelling_of_the_settings_directory_is_recognized() {
        let place = Place::new();
        let link = |to: &Path, from: &str| std::os::unix::fs::symlink(to, place.at(from)).unwrap();
        link(&place.at("home/.lattice"), "project/directory");
        link(&place.at("home/.lattice/trust.json"), "project/dangling");
        link(Path::new("../home/.lattice/new.json"), "project/relative");
        link(&place.at("project/dangling"), "project/twice");
        for path in [
            "home/.lattice",
            "home/.lattice/trust.json",
            "home/.lattice/prompts/deeper/still.md",
            "project/../home/.lattice/trust.json",
            "project/missing/../../home/.lattice/trust.json",
            "project/directory/trust.json",
            "project/dangling",
            "project/relative",
            "project/twice",
        ] {
            assert!(place.holds(path), "{path}");
        }
    }

    #[test]
    fn another_letter_case_is_recognized_whether_or_not_the_directory_exists() {
        let place = Place::new();
        std::fs::remove_dir(place.at("home/.lattice")).unwrap();
        assert!(place.holds("home/.LATTICE/Trust.json"));
        // Where the volume tells the two apart, this is simply another directory
        std::fs::create_dir(place.at("home/.lattice")).unwrap();
        if place.at("home/.LATTICE").exists() {
            assert!(place.holds("home/.LATTICE/Trust.json"));
        }
    }

    #[test]
    fn a_settings_file_kept_elsewhere_is_recognized_and_its_neighbours_are_not() {
        let place = Place::new();
        assert!(place.holds("elsewhere/models.json"));
        std::fs::create_dir(place.at("elsewhere")).unwrap();
        std::fs::write(place.at("elsewhere/models.json"), "{}").unwrap();
        assert!(place.holds("elsewhere/models.json"));
        assert!(!place.holds("elsewhere/other.json"));
    }

    #[test]
    fn ordinary_files_are_not_settings() {
        let place = Place::new();
        for path in [
            "project/src/main.rs",
            "project/.lattice/skills/x/SKILL.md",
            "home/.latticework/file",
            "home/notes.md",
        ] {
            assert!(!place.holds(path), "{path}");
        }
    }

    /// People keep settings with their dotfiles and link to them.
    #[test]
    fn a_setting_that_is_a_link_is_recognized_by_its_name_and_by_its_target() {
        let place = Place::new();
        std::fs::create_dir_all(place.at("dotfiles/prompts")).unwrap();
        std::fs::write(place.at("dotfiles/models.json"), "{}").unwrap();
        std::fs::write(place.at("dotfiles/vimrc"), "").unwrap();
        for (name, target) in [
            ("models.json", "../../dotfiles/models.json"),
            ("prompts", "../../dotfiles/prompts"),
            ("assembly.json", "../../dotfiles/not-yet.json"),
        ] {
            let link = place.at("home/.lattice").join(name);
            std::os::unix::fs::symlink(target, link).unwrap();
        }
        for path in [
            "home/.lattice/models.json",
            "home/.lattice/prompts/mine.md",
            "home/.lattice/assembly.json",
            "dotfiles/models.json",
            "dotfiles/prompts/mine.md",
            "dotfiles/not-yet.json",
        ] {
            assert!(place.holds(path), "{path}");
        }
        assert!(!place.holds("dotfiles/vimrc"));
        assert!(!place.holds("dotfiles/other.json"));
    }

    #[test]
    fn another_name_for_a_setting_s_contents_is_recognized() {
        let place = Place::new();
        std::fs::write(place.at("home/.lattice/trust.json"), "{}").unwrap();
        std::fs::hard_link(
            place.at("home/.lattice/trust.json"),
            place.at("project/copy"),
        )
        .unwrap();
        assert!(place.holds("project/copy"));
    }

    /// macOS offers every directory of a home under a second path.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_missing_file_is_recognized_in_a_directory_reached_another_way() {
        let place = Place::new();
        std::fs::create_dir_all(place.at("elsewhere")).unwrap();
        let direct = place
            .at("elsewhere")
            .canonicalize()
            .unwrap()
            .join("models.json");
        let other = Path::new("/System/Volumes/Data").join(direct.strip_prefix("/").unwrap());
        let directory = place.at("home/.lattice");
        assert!(holds_among(&other, &directory, [direct].into_iter()).unwrap());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_file_named_by_number_is_refused() {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::MetadataExt;
        let place = Place::new();
        let path = place.at("home/.lattice/trust.json");
        let file = std::fs::File::create(&path).unwrap();
        let data = file.metadata().unwrap();
        for path in [
            format!("/dev/fd/{}", file.as_raw_fd()),
            format!("/.vol/{}/{}", data.dev(), data.ino()),
            "/dev/stdout".to_string(),
        ] {
            assert!(holds(Path::new(&path)).is_err(), "{path}");
        }
        assert!(!holds(Path::new("/dev/null")).unwrap());
    }

    #[test]
    fn a_loop_of_links_is_refused_rather_than_followed_forever() {
        let place = Place::new();
        std::os::unix::fs::symlink(place.at("project/b"), place.at("project/a")).unwrap();
        std::os::unix::fs::symlink(place.at("project/a"), place.at("project/b")).unwrap();
        let none = std::iter::empty();
        assert!(holds_among(&place.at("project/a"), &place.at("home/.lattice"), none).is_err());
    }
}
