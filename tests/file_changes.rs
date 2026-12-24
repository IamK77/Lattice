//! What `Write` and `Edit` replace is kept, and the ledger is told of a change
//! before it is made.
#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::collections::HashMap;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use lattice::components::file_change::FILE_CHANGE;
use lattice::components::fs_tools;
use lattice::core_events as ce;
use lattice::{
    AssemblyManifest, Component, ComponentInstance, ComponentManifest, Ctx, EventDraft,
    EventEnvelope, EventLog, Factory, Kernel, KernelOptions, PortDecl, Wire,
};

struct Driver;
impl Component for Driver {
    fn handle(&mut self, _: &str, _: &EventEnvelope, _: &mut Ctx) {}
}

fn kernel(ledger: Option<PathBuf>) -> Kernel {
    kernel_with(fs_tools::writer_manifest(), ledger)
}

fn kernel_with(writer_manifest: ComponentManifest, ledger: Option<PathBuf>) -> Kernel {
    let driver = ComponentManifest {
        name: "driver".into(),
        outputs: vec![PortDecl::new("out", &[ce::TOOL_EXEC_STARTED])],
        ..Default::default()
    };
    let writer: Factory = Box::new(|c| Box::new(fs_tools::FsWriter::from_config(c)));
    let mut factories = HashMap::from([
        (
            "driver".to_string(),
            Box::new(|_: Option<&Value>| Box::new(Driver) as Box<dyn Component>) as Factory,
        ),
        (fs_tools::WRITER.to_string(), writer),
    ]);
    let registry = HashMap::from([
        ("driver".to_string(), driver),
        (fs_tools::WRITER.to_string(), writer_manifest),
    ]);
    let assembly = AssemblyManifest {
        instances: [
            ("driver".into(), ComponentInstance::new("driver", None)),
            (
                "fs-write".into(),
                ComponentInstance::new(fs_tools::WRITER, None),
            ),
        ]
        .into(),
        wires: vec![Wire::new("driver.out", "fs-write.execute")],
    };
    let options = KernelOptions {
        log_file: ledger,
        ..Default::default()
    };
    Kernel::start(&assembly, &registry, &mut factories, options).unwrap()
}

/// A folder to work in, and a conversation beside it.
struct Place {
    _temporary: tempfile::TempDir,
    work: PathBuf,
    ledger: PathBuf,
}

impl Place {
    fn new() -> Self {
        let temporary = tempfile::tempdir().unwrap();
        let base = temporary.path().canonicalize().unwrap();
        std::fs::create_dir(base.join("work")).unwrap();
        Self {
            work: base.join("work"),
            ledger: base.join("conversation.ledger"),
            _temporary: temporary,
        }
    }

    fn at(&self, name: &str) -> PathBuf {
        self.work.join(name)
    }

    fn put(&self, name: &str, content: impl AsRef<[u8]>, mode: u32) -> PathBuf {
        let path = self.at(name);
        std::fs::write(&path, content).unwrap();
        std::fs::set_permissions(&path, PermissionsExt::from_mode(mode)).unwrap();
        path
    }

    /// What was kept under this content's name.
    fn kept(&self, of: &Value) -> Vec<u8> {
        let name = of["sha256"].as_str().unwrap();
        std::fs::read(self.ledger.join("originals").join(name)).unwrap()
    }
}

fn write(path: &Path, content: &str) -> Value {
    json!({"tool": "Write", "arguments": {"path": path, "content": content}})
}

fn edit(path: &Path, old: &str, new: &str) -> Value {
    json!({"tool": "Edit", "arguments": {"path": path, "old": old, "new": new}})
}

/// Make these calls, all at once, and give the events they led to.
fn make(kernel: &mut Kernel, calls: &[Value]) -> Vec<EventEnvelope> {
    let before = kernel.log().replay(1).unwrap().len();
    for (n, call) in calls.iter().enumerate() {
        let mut call = call.clone();
        call["call"] = json!(format!("{before}-{n}"));
        kernel
            .injector("driver")
            .emit("out", EventDraft::new(ce::TOOL_EXEC_STARTED, &[], call));
    }
    kernel.run_until_quiescent().unwrap();
    kernel.log().replay(1).unwrap().split_off(before)
}

fn changes(events: &[EventEnvelope]) -> Vec<Value> {
    let changes = events.iter().filter(|e| e.event_type == FILE_CHANGE);
    changes.map(|e| e.payload.clone()).collect()
}

/// The one change that one call makes.
fn change(kernel: &mut Kernel, call: Value) -> Value {
    let events = make(kernel, &[call]);
    let kinds: Vec<_> = events.iter().map(|e| e.event_type.as_str()).collect();
    let expected = [ce::TOOL_EXEC_STARTED, FILE_CHANGE, ce::TOOL_EXEC_COMPLETED];
    assert_eq!(kinds, expected);
    assert_eq!(events[2].payload["status"], "ok", "{}", events[2].payload);
    assert_eq!(events[1].causes, [events[0].id.clone()]);
    assert_eq!(events[1].payload["call"], events[0].payload["call"]);
    events[1].payload.clone()
}

fn content(bytes: impl AsRef<[u8]>) -> Value {
    let bytes = bytes.as_ref();
    json!({"sha256": format!("{:x}", Sha256::digest(bytes)), "bytes": bytes.len()})
}

#[test]
fn what_a_file_held_is_kept_with_its_mode() {
    let place = Place::new();
    let mut kernel = kernel(Some(place.ledger.clone()));
    let binary: Vec<u8> = (0..=255).collect();
    let image = place.put("image", &binary, 0o755);
    let written = change(&mut kernel, write(&image, "text"));
    let mut before = content(&binary);
    before["mode"] = json!(0o755);
    assert_eq!(
        written,
        json!({"call": written["call"], "path": image, "before": before, "after": content("text")})
    );
    assert_eq!(place.kept(&written["before"]), binary);

    let edited = change(&mut kernel, edit(&image, "ex", "wist"));
    assert_eq!(edited["before"]["sha256"], written["after"]["sha256"]);
    assert_eq!(place.kept(&edited["before"]), b"text");
    assert_eq!(edited["after"], content("twistt"));
    assert_eq!(std::fs::read(&image).unwrap(), b"twistt");

    // The same content is there once, and nobody else can read it
    change(&mut kernel, write(&image, "text"));
    change(&mut kernel, write(&image, "more"));
    let originals = place.ledger.join("originals");
    let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&originals), 0o700);
    let mut names = Vec::new();
    for entry in std::fs::read_dir(&originals).unwrap() {
        let entry = entry.unwrap();
        assert_eq!(mode(&entry.path()), 0o600, "{entry:?}");
        names.push(entry.file_name().into_string().unwrap());
    }
    names.retain(|name| name != "format");
    assert_eq!(names.len(), 3, "{names:?}");
    kernel.shutdown();

    // It goes with the conversation
    EventLog::remove(&place.ledger).unwrap();
    assert!(!place.ledger.exists());
}

#[test]
fn a_new_file_is_told_from_an_empty_one_and_so_are_its_directories() {
    let place = Place::new();
    let mut kernel = kernel(Some(place.ledger.clone()));
    let empty = place.put("empty", "", 0o600);
    let written = change(&mut kernel, write(&empty, "text"));
    assert_eq!(written["before"]["bytes"], 0);
    assert_eq!(place.kept(&written["before"]), b"");

    std::fs::create_dir(place.at("a")).unwrap();
    let new = place.at("a/b/c/new");
    let written = change(&mut kernel, write(&new, "text"));
    assert!(written.as_object().unwrap().contains_key("before"));
    assert_eq!(written["before"], Value::Null);
    let directories = json!([place.at("a/b"), place.at("a/b/c")]);
    assert_eq!(written["newDirectories"], directories);

    let beside = change(&mut kernel, write(&place.at("a/b/c/other"), "text"));
    assert_eq!(beside["before"], Value::Null);
    assert_eq!(beside.get("newDirectories"), None);
}

/// Also through a link to what does not exist yet.
#[test]
fn a_change_through_links_names_the_file_itself() {
    let place = Place::new();
    let mut kernel = kernel(Some(place.ledger.clone()));
    let file = place.put("file", "old", 0o644);
    std::fs::create_dir(place.at("folder")).unwrap();
    symlink("../file", place.at("folder/link")).unwrap();
    symlink("folder", place.at("way")).unwrap();
    let written = change(&mut kernel, write(&place.at("way/link"), "new"));
    assert_eq!(written["path"], json!(file));
    assert_eq!(place.kept(&written["before"]), b"old");
    assert_eq!(std::fs::read(&file).unwrap(), b"new");

    symlink("../later", place.at("folder/dangling")).unwrap();
    let written = change(&mut kernel, write(&place.at("way/dangling"), "new"));
    assert_eq!(written["path"], json!(place.at("later")));
    assert_eq!(written["before"], Value::Null);
}

#[test]
fn what_cannot_be_kept_is_changed_all_the_same() {
    let place = Place::new();
    let mut kernel = kernel(Some(place.ledger.clone()));
    let most = 8 << 20;
    let large = place.put("large", "", 0o644);
    let file = std::fs::File::options().write(true).open(&large).unwrap();
    file.set_len(most).unwrap();
    let kept = change(&mut kernel, write(&large, "text"));
    assert_eq!(kept["before"]["bytes"], most);
    file.set_len(most + 1).unwrap();
    let events = make(&mut kernel, &[write(&large, "text")]);
    let written = &events[1].payload;
    assert_eq!(written["notKept"], "it is larger than 8 MiB");
    // The person is told as well, but only of what is an exception
    let answer = &events[2].payload["result"];
    assert_eq!(answer["notKept"], "it is larger than 8 MiB");
    let events = make(&mut kernel, &[write(&large, "more")]);
    assert_eq!(events[2].payload["result"].get("notKept"), None);
    std::fs::write(&large, "text").unwrap();
    assert_eq!(written.get("before"), None);
    assert_eq!(std::fs::read(&large).unwrap(), b"text");

    let device = change(&mut kernel, write(Path::new("/dev/null"), "text"));
    assert_eq!(device["notKept"], "it is no regular file");

    let secret = place.put("write-only", "old", 0o200);
    // Whoever may read everything can keep everything
    if std::fs::read(&secret).is_err() {
        let written = change(&mut kernel, write(&secret, "new"));
        assert!(written["notKept"].is_string(), "{written}");
        assert_eq!(written.get("before"), None);
    }

    // Somebody else could read it there
    let originals = place.ledger.join("originals");
    std::fs::set_permissions(&originals, PermissionsExt::from_mode(0o755)).unwrap();
    let file = place.put("file", "old", 0o644);
    let written = change(&mut kernel, write(&file, "new"));
    assert!(written["notKept"].as_str().unwrap().contains("private"));
    assert_eq!(std::fs::read(&file).unwrap(), b"new");
}

#[test]
fn a_call_that_changes_nothing_announces_nothing() {
    let place = Place::new();
    let mut kernel = kernel(Some(place.ledger.clone()));
    let file = place.put("file", "one one", 0o644);
    let events = make(
        &mut kernel,
        &[
            edit(&file, "two", "three"),
            edit(&file, "one", "two"),
            edit(&place.at("missing"), "a", "b"),
            write(&file, &"x".repeat((1 << 20) + 1)),
        ],
    );
    assert_eq!(changes(&events), Vec::<Value>::new());
    assert_eq!(std::fs::read(&file).unwrap(), b"one one");

    // The name of a folder, whether there is one or not
    std::fs::create_dir(place.at("folder")).unwrap();
    for folder in ["folder/", "none/"] {
        let events = make(&mut kernel, &[write(&place.at(folder), "text")]);
        assert_eq!(changes(&events), Vec::<Value>::new());
        let error = &events.last().unwrap().payload["error"];
        assert_eq!(error["code"], "tool.io", "{error}");
    }
    assert!(!place.at("none").exists());
    assert!(!place.ledger.join("originals").exists());
}

/// Calls of one turn run at the same time. Each change replaces what the one
/// before it made, and none is lost.
#[test]
fn changes_to_one_file_follow_each_other() {
    let place = Place::new();
    let mut kernel = kernel(Some(place.ledger.clone()));
    let names = "abcdefgh";
    let file = place.put("file", names, 0o644);
    let others: Vec<_> = (0..8)
        .map(|n| place.put(&n.to_string(), format!("old {n}"), 0o644))
        .collect();
    let mut calls: Vec<_> = names
        .chars()
        .map(|name| edit(&file, &name.to_string(), &name.to_uppercase().to_string()))
        .collect();
    // Under another name as well
    let linked = place.at("linked");
    std::fs::hard_link(&file, &linked).unwrap();
    for (n, call) in calls.iter_mut().enumerate().filter(|(n, _)| n % 2 == 0) {
        call["arguments"]["path"] = json!([&linked, &file][n % 4 / 2]);
    }
    calls.extend(others.iter().map(|path| write(path, "new")));
    let events = make(&mut kernel, &calls);
    assert_eq!(std::fs::read(&file).unwrap(), b"ABCDEFGH");
    let (ours, rest): (Vec<_>, Vec<_>) = changes(&events).into_iter().partition(|change| {
        [&file, &linked]
            .iter()
            .any(|name| change["path"] == json!(name))
    });
    assert_eq!((ours.len(), rest.len()), (8, 8));
    let mut now = content(names)["sha256"].clone();
    for change in ours {
        assert_eq!(change["before"]["sha256"], now);
        place.kept(&change["before"]);
        now = change["after"]["sha256"].clone();
    }
    assert_eq!(now, content("ABCDEFGH")["sha256"]);
    for change in rest {
        let n = change["path"].as_str().unwrap().chars().last().unwrap();
        assert_eq!(place.kept(&change["before"]), format!("old {n}").as_bytes());
    }
}

/// A conversation that is not recorded has no place for it.
#[test]
fn without_a_ledger_nothing_is_kept() {
    let place = Place::new();
    let mut kernel = kernel(None);
    let file = place.put("file", "old", 0o644);
    let events = make(&mut kernel, &[write(&file, "new")]);
    assert_eq!(changes(&events), Vec::<Value>::new());
    assert_eq!(std::fs::read(&file).unwrap(), b"new");
}

/// Older conversations are one file. What is in the folder beside it can be
/// read by tools that are kept to the project, so nothing is kept there.
#[test]
fn a_ledger_of_one_file_says_that_nothing_is_kept() {
    let place = Place::new();
    let ledger = place.ledger.with_file_name("old.jsonl");
    let mut kernel = kernel(Some(ledger.clone()));
    let file = place.put("file", "old", 0o644);
    let events = make(&mut kernel, &[write(&file, "new")]);
    let written = &events[1].payload;
    assert!(written["notKept"].as_str().unwrap().contains("one file"));
    // True of every change there, so it is not said each time
    assert_eq!(events[2].payload["result"].get("notKept"), None);
    assert_eq!(written.get("before"), None);
    assert!(!ledger.with_extension("").join("originals").exists());
}

fn pipe(path: &Path) {
    let made = std::process::Command::new("mkfifo").arg(path).status();
    assert!(made.unwrap().success());
}

fn wait_until(what: &str, is_so: impl Fn() -> bool) {
    let begun = Instant::now();
    while !is_so() {
        assert!(begun.elapsed() < Duration::from_secs(30), "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Writing to a pipe waits for somebody who reads it, and shows what the ledger
/// has by then.
#[test]
fn the_ledger_has_a_change_before_it_is_made() {
    let place = Place::new();
    let mut kernel = kernel(Some(place.ledger.clone()));
    let path = place.at("pipe");
    pipe(&path);
    let log = kernel.log().reader();
    std::thread::scope(|scope| {
        let ran = scope.spawn(|| make(&mut kernel, &[write(&path, "text")]));
        wait_until("the change is told", || {
            log.any(|event| event.event_type == FILE_CHANGE).unwrap()
        });
        let made = log.any(|event| event.event_type == ce::TOOL_EXEC_COMPLETED);
        assert!(!made.unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), b"text");
        let events = ran.join().unwrap();
        assert_eq!(changes(&events)[0]["notKept"], "it is no regular file");
    });
}

/// The ledger takes nothing while somebody reads it. As long as that keeps the
/// change from being recorded, the file stays as it is. That goes for the
/// second time as well, when somebody saved the file during the first.
#[test]
fn a_file_waits_for_the_ledger() {
    let place = Place::new();
    let mut kernel = kernel(Some(place.ledger.clone()));
    let log = kernel.log().reader();
    let mut caught = [0, 0];
    for n in 0..60 {
        let file = place.put(&n.to_string(), "old", 0o644);
        std::thread::scope(|scope| {
            let begun = log.snapshot_end();
            let call = write(&file, "new");
            let ran = scope.spawn(|| make(&mut kernel, &[call]));
            for (time, seen) in [("first", "old"), ("second", "theirs")].iter().enumerate() {
                // The call, or the first time that the change was told
                let before = begun + 1 + time as u64;
                while log.snapshot_end() <= before {
                    let held = log.scan_back_headers(|last, _| {
                        let now = last.seq == before;
                        if now {
                            std::thread::sleep(Duration::from_millis(100));
                            let is = std::fs::read_to_string(&file).unwrap();
                            assert_eq!(is, seen.1, "the {} time", seen.0);
                            std::fs::write(&file, "theirs").unwrap();
                        }
                        Ok(Some(now))
                    });
                    if held.unwrap() == Some(true) {
                        caught[time] += 1;
                        break;
                    }
                }
                if caught[time] == 0 {
                    break;
                }
            }
            ran.join().unwrap();
        });
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
        if caught.iter().all(|times| *times > 0) {
            return;
        }
    }
    panic!("the change was always recorded before anybody could look: {caught:?}");
}

/// One conversation hangs at a file. Another one that wants the same file is
/// told to stop in time, writes nothing later on, and can go on.
#[test]
fn a_change_that_hangs_does_not_take_another_conversation_with_it() {
    let place = Place::new();
    let mut hanging = kernel(Some(place.ledger.clone()));
    let mut hasty = fs_tools::writer_manifest();
    hasty.handle_timeout_ms = Some(3000);
    let mut other = kernel_with(hasty, Some(place.ledger.with_file_name("other.ledger")));
    let path = place.at("pipe");
    pipe(&path);
    let log = hanging.log().reader();
    std::thread::scope(|scope| {
        scope.spawn(|| make(&mut hanging, &[write(&path, "first")]));
        wait_until("the change is told", || {
            log.any(|event| event.event_type == FILE_CHANGE).unwrap()
        });
        let events = make(&mut other, &[write(&path, "second")]);
        assert_eq!(changes(&events), Vec::<Value>::new());
        let ended = events.iter().rfind(|e| ce::is_outcome(&e.event_type));
        assert_eq!(ended.unwrap().payload["status"], "cancelled");
        let free = place.at("free");
        change(&mut other, write(&free, "text"));
        // Only what the first one had to say
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
    });
}

/// The kernel refuses the event then, and says so. The file changes as before.
#[test]
fn an_assembly_that_does_not_know_the_event_can_still_write() {
    let place = Place::new();
    let mut older = fs_tools::writer_manifest();
    older.outputs.retain(|port| port.name == "outcome");
    older.events.clear();
    let mut kernel = kernel_with(older, Some(place.ledger.clone()));
    let file = place.put("file", "old", 0o644);
    let begun = Instant::now();
    let events = make(&mut kernel, &[write(&file, "new")]);
    assert!(begun.elapsed() < Duration::from_secs(5));
    assert_eq!(changes(&events), Vec::<Value>::new());
    assert_eq!(events.last().unwrap().payload["status"], "ok");
    assert_eq!(std::fs::read(&file).unwrap(), b"new");
}

/// Names are bytes there, and an event is text.
#[cfg(target_os = "linux")]
#[test]
fn a_file_whose_name_is_no_text_is_not_kept() {
    use std::os::unix::ffi::OsStrExt;
    let place = Place::new();
    let mut kernel = kernel(Some(place.ledger.clone()));
    let odd = place.work.join(std::ffi::OsStr::from_bytes(b"odd-\xff"));
    std::fs::write(&odd, "old").unwrap();
    symlink(&odd, place.at("link")).unwrap();
    let written = change(&mut kernel, write(&place.at("link"), "new"));
    assert_eq!(written["notKept"], "its path is no Unicode text");
    assert_eq!(std::fs::read(&odd).unwrap(), b"new");
}
