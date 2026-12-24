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
    is_recorded: bool,
}

impl<'a> Told<'a> {
    fn new(base: &Path, then: impl Fn(usize) + 'a) -> Self {
        Self {
            originals: base.join("originals"),
            changes: RefCell::default(),
            then: Box::new(then),
            cancelled: &|| false,
            is_recorded: true,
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
        self.is_recorded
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
    let error = put(&file, &nothing, b"ours", None, None).unwrap_err();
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

// ── Taking changes back ─────────────────────────────────

fn content_of(text: &str) -> Known {
    Some(Content {
        sha256: format!("{:x}", Sha256::digest(text)),
        bytes: text.len() as u64,
        mode: Some(0o640),
    })
}

/// From these to those contents. Nothing is that there is no file.
fn back(file: &Path, from: Option<&str>, to: Option<&str>) -> Back {
    Back {
        path: file.to_path_buf(),
        from: from.and_then(content_of),
        to: to.and_then(content_of),
        only_made: false,
    }
}

#[test]
fn what_somebody_saves_while_a_file_goes_back_is_not_lost() {
    let base = tempfile::tempdir().unwrap();
    let base = base.path().canonicalize().unwrap();
    let file = base.join("file");
    type Change = fn(&Path);
    let save: Change = |file| std::fs::write(file, "theirs").unwrap();
    let remove: Change = |file| std::fs::remove_file(file).unwrap();
    for (from, to, then, now) in [
        (Some("ours"), Some("old"), save, Some("theirs")),
        (Some("ours"), Some("old"), remove, None),
        (Some("ours"), None, save, Some("theirs")),
        (None, Some("old"), save, Some("theirs")),
    ] {
        let _ = std::fs::remove_file(&file);
        if let Some(from) = from {
            std::fs::write(&file, from).unwrap();
        }
        let told = Told::new(&base, |_| then(&file));
        let done = put_back(&back(&file, from, to), to.map(str::as_bytes), &told);
        assert_eq!(done, Err(Why::Changed), "{from:?} {to:?}");
        assert_eq!(std::fs::read_to_string(&file).ok().as_deref(), now);
    }
}

#[test]
fn a_file_goes_back_only_from_what_it_should_hold_and_only_if_that_is_kept() {
    let base = tempfile::tempdir().unwrap();
    let base = base.path().canonicalize().unwrap();
    let file = base.join("file");
    std::fs::write(&file, "ours").unwrap();
    let told = Told::new(&base, |_| {});
    let other = back(&file, Some("other"), None);
    assert_eq!(put_back(&other, None, &told), Err(Why::Changed));
    assert!(told.changes.borrow().is_empty());

    let there = back(&file, Some("ours"), None);
    let mut nowhere = Told::new(&base, |_| {});
    nowhere.originals = base.join("file/originals");
    let refused = put_back(&there, None, &nowhere);
    assert!(matches!(&refused, Err(Why::Failed(why)) if why.contains("cannot be kept")));
    assert_eq!(read(&file), "ours");

    // It is time to stop, before the change is told of and after it
    for calls in 0..4 {
        let left = Cell::new(calls);
        let stop = || match left.get() {
            0 => true,
            n => {
                left.set(n - 1);
                false
            }
        };
        let mut told = Told::new(&base, |_| {});
        told.cancelled = &stop;
        assert_eq!(put_back(&there, None, &told), Err(Why::Stopped), "{calls}");
        assert_eq!(read(&file), "ours");
    }
    assert_eq!(put_back(&there, None, &told), Ok(()));
    assert!(!file.exists());
    assert_eq!(told.kept(0), "ours");

    // One that comes back has the mode it had, whatever the process gives
    let again = back(&file, None, Some("ours"));
    assert_eq!(put_back(&again, Some(b"ours"), &told), Ok(()));
    let mode = file.metadata().unwrap().permissions();
    assert_eq!(
        std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777,
        0o640
    );
}

/// Without a record nobody could have what is there now again.
#[test]
fn nothing_goes_back_that_is_not_on_record() {
    let base = tempfile::tempdir().unwrap();
    let base = base.path().canonicalize().unwrap();
    let file = base.join("file");
    std::fs::write(&file, "ours").unwrap();
    let mut told = Told::new(&base, |_| {});
    told.is_recorded = false;
    let refused = put_back(&back(&file, Some("ours"), Some("old")), Some(b"old"), &told);
    assert!(matches!(&refused, Err(Why::Failed(why)) if why.contains("could not be recorded")));
    assert_eq!(read(&file), "ours");
}

#[test]
fn a_file_goes_back_only_where_it_was() {
    let base = tempfile::tempdir().unwrap();
    let base = base.path().canonicalize().unwrap();
    std::fs::create_dir(base.join("real")).unwrap();
    std::fs::write(base.join("real/file"), "ours").unwrap();
    symlink("real", base.join("way")).unwrap();
    symlink("real/file", base.join("link")).unwrap();
    let told = Told::new(&base, |_| {});
    for place in ["way/file", "link"] {
        let asked = back(&base.join(place), Some("ours"), Some("old"));
        let refused = put_back(&asked, Some(b"old"), &told);
        assert!(matches!(&refused, Err(Why::Failed(why)) if why.contains("somewhere else")));
    }
    assert_eq!(read(&base.join("real/file")), "ours");
    assert!(told.changes.borrow().is_empty());
}

/// It was made and Lattice ended before anything was in it. Then it does not
/// have its mode for sure. Any other has the one that somebody wants.
#[test]
fn a_file_that_was_only_made_gets_its_mode_as_well() {
    use std::os::unix::fs::PermissionsExt;
    let base = tempfile::tempdir().unwrap();
    let base = base.path().canonicalize().unwrap();
    let told = Told::new(&base, |_| {});
    for (only_made, mode) in [(true, 0o640), (false, 0o600)] {
        let file = base.join("file");
        std::fs::write(&file, "").unwrap();
        std::fs::set_permissions(&file, PermissionsExt::from_mode(0o600)).unwrap();
        let mut asked = back(&file, Some(""), Some("whole"));
        asked.only_made = only_made;
        assert_eq!(put_back(&asked, Some(b"whole"), &told), Ok(()));
        assert_eq!(read(&file), "whole");
        let now = file.metadata().unwrap().permissions().mode();
        assert_eq!(now & 0o777, mode, "{only_made}");
    }
}

/// A limit for the size of files stands in for a full disk.
#[test]
fn when_writing_fails_half_way_the_file_is_as_it_was() {
    if crate::own_home::ran_in_own_home() {
        return;
    }
    let most = libc::rlimit {
        rlim_cur: 1000,
        rlim_max: libc::RLIM_INFINITY,
    };
    // SAFETY: this process runs nothing but this test
    unsafe {
        libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
        assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &most), 0);
    }
    let base = tempfile::tempdir().unwrap();
    let base = base.path().canonicalize().unwrap();
    let told = Told::new(&base, |_| {});
    let file = base.join("file");
    let large = "x".repeat(5000);
    let make = |_: &Found| Ok(large.clone());
    std::fs::write(&file, "old").unwrap();
    for whole in [true, false] {
        let Err(Failed::Io(error)) = change(&file, whole, &told, &make) else {
            panic!("written");
        };
        assert!(!error.to_string().contains("damaged"), "{error}");
        assert_eq!(read(&file), "old");
    }
    let refused = put_back(
        &back(&file, Some("old"), Some(&large)),
        Some(large.as_bytes()),
        &told,
    );
    assert!(matches!(refused, Err(Why::Failed(_))));
    assert_eq!(read(&file), "old");
    // A new one is not left half made
    let new = base.join("folder/new");
    assert!(matches!(
        change(&new, false, &told, &make),
        Err(Failed::Io(_))
    ));
    assert!(!new.exists());
    // Its folder is there already then, and stays
    assert!(new.parent().unwrap().exists());

    // Of one that nobody has read there is nothing to put back
    let Err(Failed::Io(error)) = change(&file, false, &Unread, &make) else {
        panic!("written");
    };
    assert!(is_damaged(&error), "{error}");
    assert!(error.to_string().contains("damaged"), "{error}");

    // What was in it is named if it cannot be put back. An empty copy is not.
    let found = |old: &str| Found {
        state: State::File { mode: 0o644 },
        bytes: Some(old.len() as u64),
        content: Ok(old.into()),
        not_kept: None,
    };
    for (old, is_named) in [("y".repeat(5000), true), (String::new(), false)] {
        std::fs::write(&file, "").unwrap();
        let folder = Some(Path::new("/kept"));
        let error = put(&file, &found(&old), large.as_bytes(), None, folder).unwrap_err();
        assert_eq!(is_damaged(&error), is_named, "{error}");
        assert_eq!(
            error.to_string().contains("is in /kept/"),
            is_named,
            "{error}"
        );
    }
}

/// While it fails, somebody else saves the file: as another one of that name,
/// as editors do, or into the same.
#[test]
fn a_save_during_a_failure_is_not_written_over() {
    let base = tempfile::tempdir().unwrap();
    let base = base.path().canonicalize().unwrap();
    let file = base.join("file");
    for old in [Some("old"), None] {
        for (is_replaced, now, expected) in [
            // Even if there is nothing in it, or what we would have written
            (true, "theirs", Some("theirs")),
            (true, "", Some("")),
            (true, "ours", Some("ours")),
            (false, "theirs", Some("theirs")),
            (false, "our", old),
        ] {
            let _ = std::fs::remove_file(&file);
            if let Some(old) = old {
                std::fs::write(&file, old).unwrap();
            }
            let found = look(&file, LARGEST, &|| false);
            let mut open = File::options();
            open.write(true).create(true).truncate(true);
            let handle = open.open(&file).unwrap();
            if is_replaced {
                std::fs::write(base.join("other"), now).unwrap();
                std::fs::rename(base.join("other"), &file).unwrap();
            } else {
                std::fs::write(&file, now).unwrap();
            }
            let full = io::Error::from(io::ErrorKind::StorageFull);
            let error = set_right(handle, &file, &found, b"ours!", full, None);
            assert!(!is_damaged(&error));
            let there = std::fs::read_to_string(&file).ok();
            assert_eq!(there.as_deref(), expected, "{old:?} {is_replaced} {now:?}");
        }
    }
}

/// `Write` may be at it at the same time.
#[test]
fn a_file_goes_back_when_nobody_else_here_changes_it() {
    let base = tempfile::tempdir().unwrap();
    let base = base.path().canonicalize().unwrap();
    let file = base.join("file");
    std::fs::write(&file, "ours").unwrap();
    let begun = Instant::now();
    let stop = || begun.elapsed() > Duration::from_millis(200);
    let mut told = Told::new(&base, |_| {});
    told.cancelled = &stop;
    let asked = back(&file, Some("ours"), Some("old"));
    let held = alone(&file, &|| false);
    assert_eq!(put_back(&asked, Some(b"old"), &told), Err(Why::Stopped));
    assert_eq!(read(&file), "ours");
    drop(held);
    told.cancelled = &|| false;
    assert_eq!(put_back(&asked, Some(b"old"), &told), Ok(()));
}

/// For a conversation that keeps nothing.
struct Unread;

impl Record for Unread {
    fn originals(&self) -> Option<Result<PathBuf, String>> {
        None
    }

    fn tell(&self, _: Value) -> bool {
        true
    }

    fn cancelled(&self) -> bool {
        false
    }
}
