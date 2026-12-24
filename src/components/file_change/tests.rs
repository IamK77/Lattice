//! Somebody else comes in between, at the moment that a test chooses: a change
//! is told right before the file is written.

use std::cell::{Cell, RefCell};
use std::os::unix::fs::symlink;

use super::*;

/// Keeps what it is told, and lets something happen each time.
struct Told<'a> {
    originals: PathBuf,
    changes: RefCell<Vec<Value>>,
    then: Box<dyn Fn(usize) + 'a>,
    cancelled: &'a dyn Fn() -> bool,
}

impl<'a> Told<'a> {
    fn new(base: &Path, then: impl Fn(usize) + 'a) -> Self {
        Self {
            originals: base.join("originals"),
            changes: RefCell::default(),
            then: Box::new(then),
            cancelled: &|| false,
        }
    }

    fn kept(&self, change: usize) -> String {
        let name = self.changes.borrow()[change]["before"]["sha256"].clone();
        std::fs::read_to_string(self.originals.join(name.as_str().unwrap())).unwrap()
    }
}

impl Record for Told<'_> {
    fn originals(&self) -> Option<Result<PathBuf, String>> {
        Some(Ok(self.originals.clone()))
    }

    fn tell(&self, change: Value) -> bool {
        self.changes.borrow_mut().push(change);
        (self.then)(self.changes.borrow().len());
        true
    }

    fn cancelled(&self) -> bool {
        (self.cancelled)()
    }
}

/// Adds a word to what is there.
fn add(found: &Found) -> Result<String, Value> {
    let old = found.content.as_deref().unwrap_or_default();
    Ok(String::from_utf8_lossy(old).into_owned() + " ours")
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn what_somebody_saves_in_between_is_neither_lost_nor_mistaken_for_the_old() {
    let base = tempfile::tempdir().unwrap();
    let file = base.path().join("file");
    std::fs::write(&file, "old").unwrap();
    // Neither the length nor the time tells
    let time = file.metadata().unwrap().modified().unwrap();
    let told = Told::new(base.path(), |times| {
        if times == 1 {
            std::fs::write(&file, "new").unwrap();
            let saved = File::options().write(true).open(&file).unwrap();
            saved.set_modified(time).unwrap();
        }
    });
    let changed = change(&file, true, &told, &add);
    assert!(changed.is_ok_and(|(found, _)| found.content.unwrap() == b"new"));
    assert_eq!(read(&file), "new ours");
    assert_eq!(told.changes.borrow().len(), 2);
    assert_eq!((told.kept(0), told.kept(1)), ("old".into(), "new".into()));
}

#[test]
fn a_file_that_somebody_creates_in_between_is_not_taken_for_new() {
    let base = tempfile::tempdir().unwrap();
    let file = base.path().join("folder/file");
    let told = Told::new(base.path(), |times| {
        if times == 1 {
            std::fs::create_dir(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "theirs").unwrap();
        }
    });
    assert!(change(&file, false, &told, &add).is_ok());
    assert_eq!(read(&file), "theirs ours");
    assert_eq!(told.changes.borrow()[0]["before"], Value::Null);
    assert_eq!(told.kept(1), "theirs");
}

#[test]
fn a_file_that_goes_away_in_between_is_created() {
    let base = tempfile::tempdir().unwrap();
    let file = base.path().join("file");
    std::fs::write(&file, "old").unwrap();
    let told = Told::new(base.path(), |times| {
        if times == 1 {
            std::fs::remove_file(&file).unwrap();
        }
    });
    let changed = change(&file, false, &told, &add);
    assert!(changed.is_ok_and(|(found, _)| found.is_nothing()));
    assert_eq!(read(&file), " ours");
    assert_eq!(told.changes.borrow()[1]["before"], Value::Null);
}

#[test]
fn a_file_that_somebody_keeps_changing_is_left_to_them() {
    let base = tempfile::tempdir().unwrap();
    let file = base.path().join("file");
    std::fs::write(&file, "0").unwrap();
    let save = |times: usize| std::fs::write(&file, times.to_string()).unwrap();
    let told = Told::new(base.path(), save);
    let Err(Failed::Io(error)) = change(&file, false, &told, &add) else {
        panic!("written");
    };
    assert_eq!(error.kind(), io::ErrorKind::ResourceBusy);
    assert_eq!(read(&file), TRIES.to_string());
}

/// A sync client may mark a file each time that something happens to it.
#[test]
fn a_file_with_the_same_content_has_not_changed() {
    let base = tempfile::tempdir().unwrap();
    let file = base.path().join("file");
    std::fs::write(&file, "old").unwrap();
    let told = Told::new(base.path(), |_| {
        let marked = File::options().write(true).open(&file).unwrap();
        marked
            .set_modified(std::time::SystemTime::UNIX_EPOCH)
            .unwrap();
    });
    assert!(change(&file, false, &told, &add).is_ok());
    assert_eq!(read(&file), "old ours");
    assert_eq!(told.changes.borrow().len(), 1);
}

#[test]
fn a_file_with_another_mode_is_kept_again() {
    use std::os::unix::fs::PermissionsExt;
    let base = tempfile::tempdir().unwrap();
    let file = base.path().join("file");
    std::fs::write(&file, "old").unwrap();
    let mode = |mode| std::fs::set_permissions(&file, PermissionsExt::from_mode(mode)).unwrap();
    mode(0o644);
    let told = Told::new(base.path(), |_| mode(0o600));
    assert!(change(&file, false, &told, &add).is_ok());
    let told = told.changes.borrow();
    let modes: Vec<_> = told
        .iter()
        .map(|change| &change["before"]["mode"])
        .collect();
    assert_eq!(modes, [0o644, 0o600]);
}

/// It does not matter then what was seen before.
#[test]
fn a_new_file_takes_the_place_of_none() {
    let base = tempfile::tempdir().unwrap();
    let file = base.path().join("file");
    let nothing = look(&file, LARGEST, &|| false);
    assert!(nothing.is_nothing());
    std::fs::write(&file, "theirs").unwrap();
    let error = put(&file, &nothing, "ours").unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(read(&file), "theirs");
}

#[test]
fn a_change_that_is_never_recorded_is_not_made() {
    struct Deaf;
    impl Record for Deaf {
        fn originals(&self) -> Option<Result<PathBuf, String>> {
            Some(Err("not here".into()))
        }
        fn tell(&self, _: Value) -> bool {
            false
        }
        fn cancelled(&self) -> bool {
            false
        }
    }
    let base = tempfile::tempdir().unwrap();
    let file = base.path().join("file");
    std::fs::write(&file, "old").unwrap();
    let Err(Failed::Io(error)) = change(&file, false, &Deaf, &add) else {
        panic!("written");
    };
    assert!(error.to_string().contains("could not be recorded"));
    assert_eq!(read(&file), "old");
}

#[test]
fn a_change_that_is_called_off_when_it_is_told_is_not_made() {
    let base = tempfile::tempdir().unwrap();
    let file = base.path().join("folder/file");
    let over = Cell::new(false);
    let cancelled = || over.get();
    let mut told = Told::new(base.path(), |_| over.set(true));
    told.cancelled = &cancelled;
    let ended = change(&file, false, &told, &add);
    assert!(matches!(ended, Err(Failed::Cancelled)));
    assert!(!file.parent().unwrap().exists());
}

/// Whoever has it may hang. Then the others have to be able to stop, and those
/// that want another file do not wait at all.
#[test]
fn waiting_for_a_file_ends_when_it_is_time_to_stop() {
    let base = tempfile::tempdir().unwrap();
    let base = base.path().canonicalize().unwrap();
    let file = base.join("file");
    std::fs::write(&file, "old").unwrap();
    std::fs::hard_link(&file, base.join("other-name")).unwrap();
    let missing = base.join("missing");
    let never = || false;
    let held = (alone(&file, &never), alone(&missing, &never));
    let begun = Instant::now();
    let soon = || begun.elapsed() > Duration::from_millis(100);
    for name in ["file", "other-name", "missing"] {
        assert!(alone(&base.join(name), &soon).is_none(), "{name}");
    }
    assert!(alone(&base.join("free"), &soon).is_some());
    drop(held);
    assert!(alone(&file, &never).is_some());
}

/// `Walk` takes the way that the names say. Nothing is made for a folder that
/// the path only passes through.
#[test]
fn a_path_that_turns_back_makes_no_folders() {
    let base = tempfile::tempdir().unwrap();
    let base = base.path().canonicalize().unwrap();
    let told = Told::new(&base, |_| ());
    let asked = base.join("made/deep/../../file");
    assert!(change(&asked, false, &told, &add).is_ok());
    let told = told.changes.borrow();
    assert_eq!(told[0]["path"], json!(base.join("file")));
    assert_eq!(told[0].get("newDirectories"), None);
    assert!(base.join("file").is_file() && !base.join("made").exists());
}

/// On a disk that takes both for one, as most Macs have.
#[test]
fn one_file_has_one_path_however_it_is_spelled() {
    let base = tempfile::tempdir().unwrap();
    let base = base.path().canonicalize().unwrap();
    std::fs::create_dir(base.join("Folder")).unwrap();
    if !base.join("fOLDER").exists() {
        return;
    }
    std::fs::write(base.join("Folder/Name"), "old").unwrap();
    let told = Told::new(&base, |_| ());
    for asked in ["folder/name", "fOLDER/NAME", "folder/new"] {
        assert!(change(&base.join(asked), false, &told, &add).is_ok());
    }
    let told = told.changes.borrow();
    assert_eq!(told[0]["path"], json!(base.join("Folder/Name")));
    assert_eq!(told[1]["path"], told[0]["path"]);
    assert_eq!(told[2]["path"], json!(base.join("Folder/new")));
}

/// Something else can be put in a file's place before it is opened.
#[test]
fn opening_follows_no_link_and_waits_for_nobody() {
    let base = tempfile::tempdir().unwrap();
    let at = |name: &str| base.path().join(name);
    std::fs::write(at("file"), "old").unwrap();
    symlink("file", at("link")).unwrap();
    let mut pipe = std::process::Command::new("mkfifo");
    assert!(pipe.arg(at("pipe")).status().unwrap().success());
    assert!(open(&at("file")).is_ok());
    assert!(open(&at("link")).is_err());
    assert!(open(&at("pipe")).is_ok_and(|pipe| !pipe.metadata().unwrap().is_file()));
}
