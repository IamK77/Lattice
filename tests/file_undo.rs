//! Changes to files are taken back, and that too: real files, a real ledger,
//! and `Write` and `Edit` as the model uses them.
#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::collections::HashMap;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use lattice::components::file_undo::{self, CHANNEL, FILE_RETURN, UNDONE};
use lattice::components::{file_change::FILE_CHANGE, fs_tools};
use lattice::core_events as ce;
use lattice::undo::{self, Plan, Request, What, Why};
use lattice::{
    AssemblyManifest, Component, ComponentInstance, ComponentManifest, Ctx, EventDraft,
    EventEnvelope, EventLog, Factory, Kernel, KernelOptions, PortDecl, Wire,
};

struct Driver;
impl Component for Driver {
    fn handle(&mut self, _: &str, _: &EventEnvelope, _: &mut Ctx) {}
}

/// A folder to work in, and a conversation beside it.
struct Here {
    _temporary: tempfile::TempDir,
    work: PathBuf,
    ledger: PathBuf,
}

impl Here {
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

    fn put(&self, name: &str, content: impl AsRef<[u8]>, mode: u32) {
        let path = self.at(name);
        std::fs::write(&path, content).unwrap();
        std::fs::set_permissions(&path, PermissionsExt::from_mode(mode)).unwrap();
    }

    /// Every file and directory there is, with what is in it and its mode.
    fn all(&self) -> Vec<(String, Vec<u8>, u32)> {
        let mut all = Vec::new();
        let mut ahead = vec![self.work.clone()];
        while let Some(folder) = ahead.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                let about = path.symlink_metadata().unwrap();
                let name = path.strip_prefix(&self.work).unwrap().display().to_string();
                let content = match about.is_dir() {
                    true => Vec::new(),
                    false => std::fs::read(&path).unwrap(),
                };
                all.push((name, content, about.permissions().mode() & 0o7777));
                if about.is_dir() {
                    ahead.push(path);
                }
            }
        }
        all.sort();
        all
    }

    fn open(&self) -> Talk<'_> {
        self.open_at(&self.ledger)
    }

    fn open_at(&self, ledger: &Path) -> Talk<'_> {
        Talk {
            here: self,
            kernel: kernel(ledger, json!({"controllers": ["person"]})),
        }
    }
}

fn kernel(ledger: &Path, settings: Value) -> Kernel {
    let person = ComponentManifest {
        name: "person".into(),
        outputs: vec![
            PortDecl::new("call", &[ce::TOOL_EXEC_STARTED]),
            PortDecl::new("ask", &[ce::EXTERNAL_INPUT]),
            PortDecl::new("say", &[ce::USER_MESSAGE]),
        ],
        ..Default::default()
    };
    let driver = || Box::new(|_: Option<&Value>| Box::new(Driver) as Box<dyn Component>) as Factory;
    let writer: Factory = Box::new(|c| Box::new(fs_tools::FsWriter::from_config(c)));
    let undo: Factory = Box::new(|c| Box::new(file_undo::FileUndo::from_config(c)));
    let mut factories = HashMap::from([
        ("person".to_string(), driver()),
        (fs_tools::WRITER.to_string(), writer),
        (file_undo::NAME.to_string(), undo),
    ]);
    let registry = HashMap::from([
        ("person".to_string(), person),
        (fs_tools::WRITER.to_string(), fs_tools::writer_manifest()),
        (file_undo::NAME.to_string(), file_undo::manifest()),
    ]);
    let instances = [
        ("person", ComponentInstance::new("person", None)),
        ("stranger", ComponentInstance::new("person", None)),
        ("fs-write", ComponentInstance::new(fs_tools::WRITER, None)),
        (
            "undo",
            ComponentInstance::new(file_undo::NAME, Some(settings)),
        ),
    ];
    let assembly = AssemblyManifest {
        instances: instances.map(|(name, i)| (name.to_string(), i)).into(),
        wires: vec![
            Wire::new("person.call", "fs-write.execute"),
            Wire::new("person.ask", "undo.request"),
            Wire::new("stranger.ask", "undo.request"),
        ],
    };
    let options = KernelOptions {
        log_file: Some(ledger.to_path_buf()),
        stream: Some(ledger.file_stem().unwrap().to_str().unwrap().to_string()),
        ..Default::default()
    };
    Kernel::start(&assembly, &registry, &mut factories, options).unwrap()
}

struct Talk<'a> {
    here: &'a Here,
    kernel: Kernel,
}

impl Talk<'_> {
    fn emit(&mut self, from: &str, kind: &str, payload: Value) -> Vec<EventEnvelope> {
        let before = self.kernel.log().replay(1).unwrap().len();
        let draft = EventDraft::new(kind, &[], payload);
        let port = match kind {
            ce::TOOL_EXEC_STARTED => "call",
            ce::EXTERNAL_INPUT => "ask",
            _ => "say",
        };
        self.kernel.injector(from).emit(port, draft);
        self.kernel.run_until_quiescent().unwrap();
        self.kernel.log().replay(1).unwrap().split_off(before)
    }

    /// Says something, and gives the number of that.
    fn says(&mut self, text: &str) -> u64 {
        self.emit("person", ce::USER_MESSAGE, json!({"text": text}))[0].seq
    }

    fn tool(&mut self, tool: &str, arguments: Value) {
        let number = self.kernel.log().len();
        let call = json!({"call": number.to_string(), "tool": tool, "arguments": arguments});
        let events = self.emit("person", ce::TOOL_EXEC_STARTED, call);
        let end = events.last().unwrap();
        assert_eq!(end.payload["status"], "ok", "{}", end.payload);
    }

    fn write(&mut self, name: &str, content: &str) {
        let path = self.here.at(name);
        self.tool("Write", json!({"path": path, "content": content}));
    }

    fn edit(&mut self, name: &str, old: &str, new: &str) {
        let path = self.here.at(name);
        self.tool("Edit", json!({"path": path, "old": old, "new": new}));
    }

    fn plan(&self, since: u64) -> Plan {
        undo::plan(&self.kernel.log().reader(), since).unwrap()
    }

    fn request(&self, since: u64) -> Value {
        let plan = self.plan(since);
        let request = Request {
            request: "r".into(),
            since,
            before: "this".into(),
            is_undo: false,
            files: plan.back,
            directories: plan.directories,
        };
        let mut payload = serde_json::to_value(request).unwrap();
        payload["channel"] = json!(CHANNEL);
        payload
    }

    /// Asks for what the plan says, and gives all that became of it. The first
    /// event is the request.
    fn takes_back(&mut self, since: u64) -> Vec<EventEnvelope> {
        let request = self.request(since);
        self.emit("person", ce::EXTERNAL_INPUT, request)
    }

    fn events(&self, kind: &str) -> Vec<EventEnvelope> {
        let mut events = self.kernel.log().replay(1).unwrap();
        events.retain(|event| event.event_type == kind);
        events
    }

    fn log(self) -> EventLog {
        self.kernel.shutdown()
    }
}

fn undone(events: &[EventEnvelope]) -> &Value {
    let done = events.iter().find(|event| event.event_type == UNDONE);
    &done.expect("an end").payload
}

/// The paths that went back, and those that did not, with the reason.
fn outcome(here: &Here, events: &[EventEnvelope]) -> (Vec<String>, Vec<(String, String)>) {
    let files = undone(events)["files"].as_array().unwrap();
    let name = |file: &Value| {
        let path = Path::new(file["path"].as_str().unwrap());
        path.strip_prefix(&here.work).unwrap().display().to_string()
    };
    let (done, left): (Vec<_>, Vec<_>) = files.iter().partition(|file| file["done"] == true);
    let why = |file: &Value| file["why"].as_str().unwrap().to_string();
    (
        done.into_iter().map(name).collect(),
        left.into_iter()
            .map(|file| (name(file), why(file)))
            .collect(),
    )
}

#[test]
fn every_file_goes_back_as_it_was_and_forth_again() {
    let here = Here::new();
    here.put("binary", [0, 159, 146, 150], 0o600);
    here.put("script", "#!/bin/sh\n", 0o755);
    here.put("twice", "one\n", 0o640);
    here.put("theirs", "never touched", 0o644);
    symlink("twice", here.at("link")).unwrap();
    let mut talk = here.open();
    let first = talk.says("change everything");
    let before = here.all();

    talk.write("binary", "text");
    talk.write("script", "#!/bin/zsh\n");
    talk.edit("twice", "one", "two");
    talk.edit("link", "two", "three");
    talk.write("deep/er/new", "new");
    talk.write("deep/other", "new");
    let after = here.all();
    let plan = talk.plan(first);
    assert_eq!((plan.back.len(), plan.left.len()), (5, 0));

    let events = talk.takes_back(first);
    assert_eq!(here.all(), before);
    let (done, left) = outcome(&here, &events);
    let expected = ["binary", "deep/er/new", "deep/other", "script", "twice"];
    assert_eq!((done, left), (expected.map(String::from).into(), vec![]));
    let directories = [here.at("deep/er"), here.at("deep")];
    assert_eq!(undone(&events)["directories"], json!(directories));
    // Each was told of before the end was
    let kinds: Vec<_> = events.iter().map(|e| e.event_type.as_str()).collect();
    let mut expected = vec![FILE_RETURN; 7];
    expected[0] = ce::EXTERNAL_INPUT;
    expected[6] = UNDONE;
    expected.push(ce::WAKE);
    assert_eq!(kinds, expected);

    // Back to before that, all is as the model had made it
    let request = events[0].seq;
    let events = talk.takes_back(request);
    assert_eq!(here.all(), after);
    assert_eq!(outcome(&here, &events).1, []);
    // And to the beginning once more
    talk.takes_back(first);
    assert_eq!(here.all(), before);
    // Then there is nothing to do any more
    assert_eq!(talk.plan(first), Plan::default());
}

#[test]
fn it_goes_back_to_the_point_that_was_chosen() {
    let here = Here::new();
    here.put("file", "0", 0o644);
    let mut talk = here.open();
    let numbers = ["one", "two", "three"].map(|text| {
        let number = talk.says(text);
        talk.write("file", text);
        if text == "two" {
            talk.write("other", text);
        }
        number
    });
    talk.takes_back(numbers[2]);
    assert_eq!(std::fs::read(here.at("file")).unwrap(), b"two");
    talk.takes_back(numbers[1]);
    assert_eq!(std::fs::read(here.at("file")).unwrap(), b"one");
    assert!(!here.at("other").exists());
    let points = undo::points(&talk.kernel.log().reader()).unwrap();
    let said = |text: &str| What::Said {
        text: text.into(),
        images: vec![],
    };
    let undone = || What::Undone {
        before: "this".into(),
    };
    let points: Vec<_> = points.into_iter().map(|p| (p.what, p.files)).collect();
    let expected = [
        (undone(), 2),
        (undone(), 1),
        (said("three"), 1),
        (said("two"), 2),
        (said("one"), 1),
    ];
    assert_eq!(points, expected);
}

/// Between the look at the plan and the yes, or while the others go back.
#[test]
fn what_somebody_changes_after_the_plan_stays() {
    let here = Here::new();
    for name in ["changed", "deleted", "fine", "swapped"] {
        here.put(name, "old", 0o644);
    }
    std::fs::create_dir(here.at("folder")).unwrap();
    let mut talk = here.open();
    let since = talk.says("x");
    for name in ["changed", "deleted", "fine", "swapped", "made", "folder/in"] {
        talk.write(name, "ours");
    }
    let request = talk.request(since);
    std::fs::write(here.at("changed"), "theirs").unwrap();
    std::fs::remove_file(here.at("deleted")).unwrap();
    std::fs::remove_file(here.at("swapped")).unwrap();
    symlink("fine", here.at("swapped")).unwrap();
    std::fs::write(here.at("made"), "theirs").unwrap();
    std::fs::rename(here.at("folder"), here.at("moved")).unwrap();
    symlink("moved", here.at("folder")).unwrap();
    let events = talk.emit("person", ce::EXTERNAL_INPUT, request);
    let (done, left) = outcome(&here, &events);
    assert_eq!(done, ["fine"]);
    let left: Vec<_> = left.iter().map(|(name, why)| (&**name, &**why)).collect();
    let elsewhere = "its path leads somewhere else now";
    let expected = [
        ("changed", "somebody else changed it"),
        ("deleted", "somebody else changed it"),
        ("folder/in", elsewhere),
        ("made", "somebody else changed it"),
        ("swapped", elsewhere),
    ];
    assert_eq!(left, expected);
    let read = |name: &str| std::fs::read_to_string(here.at(name)).unwrap();
    assert_eq!(
        (read("changed"), read("made")),
        ("theirs".into(), "theirs".into())
    );
    assert_eq!(
        (read("fine"), read("moved/in")),
        ("old".into(), "ours".into())
    );
    assert!(!here.at("deleted").exists());
}

/// Lattice ended after the first of three files. Nothing goes on by itself.
#[test]
fn an_undo_that_was_cut_short_is_told_of_and_waits() {
    let here = Here::new();
    for name in ["a", "b", "c"] {
        here.put(name, "old", 0o644);
    }
    let mut talk = here.open();
    let since = talk.says("x");
    for name in ["a", "b", "c"] {
        talk.write(name, "new");
    }
    let request = talk.request(since);
    drop(talk.log());

    // What it had written until then
    let declared = [fs_tools::writer_manifest(), file_undo::manifest()];
    let mut types = ce::core_event_decls();
    types.extend(declared.into_iter().flat_map(|manifest| manifest.events));
    let mut log = EventLog::open(types, "conversation", Some(here.ledger.clone())).unwrap();
    let draft = EventDraft::new(ce::EXTERNAL_INPUT, &[], request.clone());
    let asked = log.append(draft, "person").unwrap();
    let file = &request["files"][0];
    let change = json!({"path": file["path"], "before": file["from"], "after": file["to"]});
    log.append(EventDraft::new(FILE_RETURN, &[&asked.id], change), "undo")
        .unwrap();
    drop(log);
    let kept = file["from"]["sha256"].as_str().unwrap();
    let kept = here.ledger.join("originals").join(kept);
    std::fs::write(&kept, "new").unwrap();
    std::fs::set_permissions(&kept, PermissionsExt::from_mode(0o600)).unwrap();
    std::fs::write(here.at("a"), "old").unwrap();

    let read = || ["a", "b", "c"].map(|name| std::fs::read_to_string(here.at(name)).unwrap());
    for start in 0..2 {
        let mut talk = here.open();
        talk.kernel.run_until_quiescent().unwrap();
        assert_eq!(read(), ["old", "new", "new"], "start {start}");
        let ends = talk.events(UNDONE);
        assert_eq!(ends.len(), 1, "once, whenever it is opened again");
        assert_eq!(ends[0].payload["cutShort"], true);
        assert_eq!(ends[0].causes, std::slice::from_ref(&asked.id));
        let (done, left) = outcome(&here, &ends);
        assert_eq!((done.len(), left.len()), (1, 2));
        let notes = talk.events(ce::WAKE);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].payload["quiet"], true);
        let summary = notes[0].payload["summary"].as_str().unwrap();
        assert!(summary.contains("1 of 3 files went back"), "{summary}");
        drop(talk.log());
    }
    // The person can take back what was done of it, and go on with the rest
    let mut talk = here.open();
    talk.takes_back(asked.seq);
    assert_eq!(read(), ["new", "new", "new"]);
    talk.takes_back(since);
    assert_eq!(read(), ["old", "old", "old"]);
}

/// What a process writes until it is killed: the request, and the first file is
/// begun. `now` is what is in that file then.
fn killed_at_the_first_file(here: &Here, now: Option<&str>) -> (u64, String) {
    here.put("a", "old", 0o755);
    here.put("b", "old", 0o644);
    let mut talk = here.open();
    let since = talk.says("x");
    talk.write("a", "new");
    talk.write("b", "new");
    let request = talk.request(since);
    drop(talk.log());
    let declared = [fs_tools::writer_manifest(), file_undo::manifest()];
    let mut types = ce::core_event_decls();
    types.extend(declared.into_iter().flat_map(|manifest| manifest.events));
    let mut log = EventLog::open(types, "conversation", Some(here.ledger.clone())).unwrap();
    let draft = EventDraft::new(ce::EXTERNAL_INPUT, &[], request.clone());
    let asked = log.append(draft, "person").unwrap();
    let Some(now) = now else {
        return (since, asked.id);
    };
    let file = &request["files"][0];
    let kept = here.ledger.join("originals");
    let kept = kept.join(file["from"]["sha256"].as_str().unwrap());
    std::fs::write(&kept, "new").unwrap();
    std::fs::set_permissions(&kept, PermissionsExt::from_mode(0o600)).unwrap();
    let change = json!({"path": file["path"], "before": file["from"], "after": file["to"]});
    log.append(EventDraft::new(FILE_RETURN, &[&asked.id], change), "undo")
        .unwrap();
    std::fs::write(here.at("a"), now).unwrap();
    (since, asked.id)
}

/// Emptied, or with a beginning of the old in it. Neither way is closed then.
#[test]
fn a_file_that_was_being_written_can_go_on_and_back() {
    for now in ["", "ol"] {
        for goes_on in [true, false] {
            let here = Here::new();
            let (since, asked) = killed_at_the_first_file(&here, Some(now));
            let mut talk = here.open();
            talk.kernel.run_until_quiescent().unwrap();
            let ends = talk.events(UNDONE);
            let (done, left) = outcome(&here, &ends);
            assert_eq!(done.len(), 0);
            assert_eq!(left[0], ("a".into(), "a change to it was cut short".into()));
            let asked = talk.kernel.log().reader().get(&asked).unwrap().unwrap().seq;
            let (to, both) = match goes_on {
                true => (since, ["old", "old"]),
                false => (asked, ["new", "new"]),
            };
            talk.takes_back(to);
            let read = |name| std::fs::read_to_string(here.at(name)).unwrap();
            assert_eq!([read("a"), read("b")], both, "{now:?}");
            let mode = here.at("a").metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o755);
        }
    }
}

/// `Write` was killed, and `now` is what is in the file since.
fn write_killed(here: &Here, old: &str, new: &str, now: &str) -> Plan {
    here.put("file", old, 0o644);
    let mut talk = here.open();
    let since = talk.says("x");
    // So that the old is kept
    talk.write("file", old);
    drop(talk.log());
    let mut types = ce::core_event_decls();
    types.extend(fs_tools::writer_manifest().events);
    let mut log = EventLog::open(types, "conversation", Some(here.ledger.clone())).unwrap();
    let path = here.at("file");
    let call = json!({"call": "k", "tool": "Write", "arguments": {"path": path, "content": new}});
    let call = log
        .append(EventDraft::new(ce::TOOL_EXEC_STARTED, &[], call), "person")
        .unwrap();
    let content = |text: &str| {
        use sha2::{Digest, Sha256};
        json!({"sha256": format!("{:x}", Sha256::digest(text)), "bytes": text.len(), "mode": 420})
    };
    let change = json!({"call": "k", "path": path, "before": content(old), "after": content(new)});
    log.append(
        EventDraft::new(FILE_CHANGE, &[&call.id], change),
        "fs-write",
    )
    .unwrap();
    drop(log);
    std::fs::write(&path, now).unwrap();
    here.open().plan(since)
}

/// What is in the file may be a beginning of what `Write` was to put there. If
/// it is one of the old as well, somebody may have shortened that.
#[test]
fn a_beginning_is_ours_only_if_it_is_nobody_elses() {
    let list = ("one\ntwo\nthree\n", "one\ntwo\nthree\nfour\n");
    for (old, new, now, is_ours) in [
        ("old", "new text", "new t", true),
        ("old", "new text", "", true),
        ("old", "new text", "New", false),
        (list.0, list.1, "one\n", false),
        (list.0, list.1, "one\ntwo\nthree\nfo", true),
    ] {
        let here = Here::new();
        let plan = write_killed(&here, old, new, now);
        assert_eq!(plan.back.len(), usize::from(is_ours), "{now:?}");
        if !is_ours {
            let Why::Unclear(Some(kept)) = &plan.left[0].why else {
                panic!("{:?}", plan.left);
            };
            assert_eq!(std::fs::read_to_string(kept).unwrap(), old);
        }
    }
}

/// The first `Write` is refused, and the person makes the file their own.
#[test]
fn what_the_person_does_after_a_refusal_is_theirs() {
    let here = Here::new();
    here.put("file", "one\ntwo\n", 0o444);
    let mut talk = here.open();
    let since = talk.says("x");
    let path = here.at("file");
    let call = json!({"call": "1", "tool": "Write",
        "arguments": {"path": path, "content": "one\ntwo\nthree\n"}});
    let events = talk.emit("person", ce::TOOL_EXEC_STARTED, call);
    assert_eq!(events.last().unwrap().payload["status"], "error");
    std::fs::set_permissions(&path, PermissionsExt::from_mode(0o600)).unwrap();
    here.put("file", "one\n", 0o600);
    let plan = talk.plan(since);
    assert_eq!(plan.back, []);
    assert_eq!(plan.left[0].why, Why::Changed);
    // Emptied by us then, the mode is still the one that they gave it
    talk.write("file", "");
    let since = talk.says("y");
    talk.write("file", "ours");
    talk.takes_back(since);
    assert_eq!(std::fs::read(&path).unwrap(), b"");
    let mode = path.metadata().unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

/// The files were removed, and Lattice ended before it came to their folders.
#[test]
fn folders_that_an_undo_did_not_come_to_go_with_the_rest() {
    let here = Here::new();
    let mut talk = here.open();
    let since = talk.says("x");
    talk.write("a/b/new", "new");
    let request = talk.request(since);
    drop(talk.log());
    let mut types = ce::core_event_decls();
    types.extend(file_undo::manifest().events);
    let mut log = EventLog::open(types, "conversation", Some(here.ledger.clone())).unwrap();
    let draft = EventDraft::new(ce::EXTERNAL_INPUT, &[], request.clone());
    let asked = log.append(draft, "person").unwrap();
    let file = &request["files"][0];
    let change = json!({"path": file["path"], "before": file["from"], "after": null});
    log.append(EventDraft::new(FILE_RETURN, &[&asked.id], change), "undo")
        .unwrap();
    drop(log);
    std::fs::remove_file(here.at("a/b/new")).unwrap();
    let mut talk = here.open();
    talk.kernel.run_until_quiescent().unwrap();
    let plan = talk.plan(since);
    assert_eq!(plan.back, []);
    assert!(plan.changes_something());
    assert_eq!(plan.directories, [here.at("a/b"), here.at("a")]);
    let events = talk.takes_back(since);
    assert_eq!(
        events.last().unwrap().event_type,
        UNDONE,
        "nothing for the model"
    );
    assert!(!here.at("a").exists());
    assert_eq!(talk.plan(since), Plan::default());
    // That undo is through. A folder of that name is somebody's own now
    std::fs::create_dir(here.at("a")).unwrap();
    talk.write("a/b/new", "new");
    talk.takes_back(since);
    std::fs::create_dir(here.at("a")).ok();
    assert_eq!(talk.plan(since), Plan::default());
}

/// Then the files are as they were, and there is nothing to tell. If a start
/// is cut short itself, the next one tells.
#[test]
fn what_is_told_after_an_end_does_not_depend_on_when_it_came() {
    let here = Here::new();
    killed_at_the_first_file(&here, None);
    let mut talk = here.open();
    talk.kernel.run_until_quiescent().unwrap();
    assert_eq!(talk.events(UNDONE).len(), 0);
    assert_eq!(talk.events(ce::WAKE).len(), 0);
    drop(talk.log());

    let here = Here::new();
    killed_at_the_first_file(&here, Some("old"));
    // A process that began and got no further
    let mut log = EventLog::open(
        ce::core_event_decls(),
        "conversation",
        Some(here.ledger.clone()),
    )
    .unwrap();
    let begun = EventDraft::new(
        ce::STREAM_RESUMED,
        &[],
        json!({"lattice": "0", "resumed": "then", "fromSeq": 1}),
    );
    log.append(begun, "kernel").unwrap();
    drop(log);
    let mut talk = here.open();
    talk.kernel.run_until_quiescent().unwrap();
    assert_eq!(talk.events(UNDONE).len(), 1);
    let through = talk.kernel.log().len() as u64;
    drop(talk.log());

    // In a branch from before that, it is the first one's business
    let branch = here.ledger.with_file_name("branch.ledger");
    EventLog::fork(&here.ledger, through - 3, &branch, "branch").unwrap();
    let mut talk = here.open_at(&branch);
    talk.kernel.run_until_quiescent().unwrap();
    assert_eq!(talk.events(UNDONE).len(), 0);
}

/// Somebody else's folder is not in the plan, whatever the request says.
#[test]
fn only_folders_that_were_made_for_the_files_are_removed() {
    let here = Here::new();
    std::fs::create_dir(here.at("theirs")).unwrap();
    let mut talk = here.open();
    let since = talk.says("x");
    talk.write("ours/new", "new");
    let mut request = talk.request(since);
    request["directories"] = json!([here.at("theirs"), here.at("ours")]);
    let events = talk.emit("person", ce::EXTERNAL_INPUT, request);
    assert_eq!(undone(&events)["directories"], json!([here.at("ours")]));
    assert!(here.at("theirs").exists() && !here.at("ours").exists());
}

#[test]
fn a_branch_goes_back_to_before_it_with_what_its_ancestors_kept() {
    let here = Here::new();
    here.put("file", "old", 0o644);
    let mut talk = here.open();
    let since = talk.says("x");
    talk.write("file", "new");
    let log = talk.log();
    let through = log.len() as u64;
    drop(log);
    let branches = ["first.ledger", "second.ledger"].map(|name| here.ledger.with_file_name(name));
    EventLog::fork(&here.ledger, through, &branches[0], "first").unwrap();
    EventLog::fork(&branches[0], through, &branches[1], "second").unwrap();
    let mut talk = here.open_at(&branches[1]);
    talk.write("file", "newer");
    let events = talk.takes_back(since);
    assert_eq!(outcome(&here, &events).0, ["file"]);
    assert_eq!(std::fs::read(here.at("file")).unwrap(), b"old");
}

#[test]
fn what_was_kept_and_is_not_there_or_is_different_is_missed_by_name() {
    let here = Here::new();
    here.put("gone", "old 1", 0o644);
    here.put("broken", "old 2", 0o644);
    let mut talk = here.open();
    let since = talk.says("x");
    talk.write("gone", "new");
    talk.write("broken", "new");
    let kept = |talk: &Talk, name: &str| {
        let change = talk.events(FILE_CHANGE);
        let path = here.at(name);
        let change = change.iter().find(|e| e.payload["path"] == json!(path));
        let sha256 = change.unwrap().payload["before"]["sha256"].clone();
        here.ledger.join("originals").join(sha256.as_str().unwrap())
    };
    let broken = kept(&talk, "broken");
    std::fs::set_permissions(&broken, PermissionsExt::from_mode(0o600)).unwrap();
    std::fs::write(&broken, "0ld 2").unwrap();
    let request = talk.request(since);
    std::fs::remove_file(kept(&talk, "gone")).unwrap();
    let plan = talk.plan(since);
    assert_eq!(plan.back.len(), 1);
    assert!(matches!(plan.left[0].why, Why::NotKept(_)));
    let events = talk.emit("person", ce::EXTERNAL_INPUT, request);
    let (done, left) = outcome(&here, &events);
    assert_eq!((done.len(), left.len()), (0, 2));
    assert!(
        left.iter().all(|(_, why)| why.contains("was not kept")),
        "{left:?}"
    );
    assert_eq!(std::fs::read(here.at("gone")).unwrap(), b"new");
    assert_eq!(std::fs::read(here.at("broken")).unwrap(), b"new");
}

#[test]
fn only_the_person_can_ask_and_only_for_what_we_changed() {
    let here = Here::new();
    here.put("file", "old", 0o644);
    here.put("theirs", "theirs", 0o644);
    let mut talk = here.open();
    let since = talk.says("x");
    talk.write("file", "new");
    let request = talk.request(since);
    let events = talk.emit("stranger", ce::EXTERNAL_INPUT, request.clone());
    assert!(undone(&events)["error"]
        .as_str()
        .unwrap()
        .contains("may not ask"));
    let mut wrong = request.clone();
    wrong["since"] = json!("then");
    let events = talk.emit("person", ce::EXTERNAL_INPUT, wrong);
    assert_eq!(undone(&events)["request"], "r");
    assert!(undone(&events)["error"].is_string());

    // A file that nobody changed here, and another content for one that was
    let mut other = request.clone();
    other["files"][0]["path"] = json!(here.at("theirs"));
    other["files"][0]["to"] = Value::Null;
    talk.emit("person", ce::EXTERNAL_INPUT, other);
    assert_eq!(std::fs::read(here.at("theirs")).unwrap(), b"theirs");
    let mut other = request;
    other["files"][0]["to"] = Value::Null;
    let events = talk.emit("person", ce::EXTERNAL_INPUT, other);
    assert_eq!(outcome(&here, &events).0.len(), 0);
    assert_eq!(std::fs::read(here.at("file")).unwrap(), b"new");
    // Nor is another input any of its business
    let events = talk.emit("person", ce::EXTERNAL_INPUT, json!({"channel": "other"}));
    assert_eq!(events.len(), 1);
}

#[test]
fn a_directory_that_has_something_else_in_it_stays() {
    let here = Here::new();
    let mut talk = here.open();
    let since = talk.says("x");
    talk.write("a/b/new", "new");
    here.put("a/theirs", "theirs", 0o644);
    let events = talk.takes_back(since);
    assert_eq!(undone(&events)["directories"], json!([here.at("a/b")]));
    let there: Vec<_> = here.all().into_iter().map(|(name, ..)| name).collect();
    assert_eq!(there, ["a", "a/theirs"]);
}

#[test]
fn the_model_hears_of_it_without_a_turn() {
    let here = Here::new();
    here.put("file", "old", 0o644);
    let mut talk = here.open();
    let since = talk.says("x");
    talk.write("file", "new");
    talk.write("made", "new");
    let request = talk.request(since);
    std::fs::write(here.at("file"), "theirs").unwrap();
    let events = talk.emit("person", ce::EXTERNAL_INPUT, request);
    let note = &events.last().unwrap();
    assert_eq!(note.event_type, ce::WAKE);
    assert_eq!(note.payload["quiet"], true);
    let expected = "What Write and Edit did to 1 file since \u{201c}this\u{201d} was taken back, \
                    and 1 file stayed as it is.";
    assert_eq!(note.payload["summary"], expected);
    assert_eq!(note.payload["body"]["removed"], json!([here.at("made")]));
    assert_eq!(note.payload["body"]["stayed"], json!([here.at("file")]));
}

#[test]
fn an_undo_of_an_undo_is_called_that() {
    let here = Here::new();
    let mut talk = here.open();
    let since = talk.says("x");
    talk.write("made", "new");
    let asked = talk.takes_back(since)[0].seq;
    let mut request = talk.request(asked);
    request["is_undo"] = json!(true);
    let events = talk.emit("person", ce::EXTERNAL_INPUT, request);
    let note = &events.last().unwrap().payload;
    assert_eq!(
        note["summary"],
        "An undo was taken back: 1 file as before it."
    );
    assert!(here.at("made").exists());
}

/// In a conversation that the person comes to from another one.
#[test]
fn the_model_hears_what_was_done_in_the_other_conversation() {
    let here = Here::new();
    let mut talk = here.open();
    let command = |n: u32| json!({"call": n.to_string(), "command": format!("run {n}")});
    let commands: Vec<_> = (0..60).map(command).collect();
    let arrival = |is_new: bool, done: Value| {
        json!({"channel": CHANNEL, "arrival": {
            "from": "/other.ledger", "isNew": is_new, "doneSince": done}})
    };
    let done = json!({"files": [here.at("a")], "commands": commands, "experts": 1});
    let events = talk.emit("stranger", ce::EXTERNAL_INPUT, arrival(true, done.clone()));
    assert_eq!(events.len(), 1, "only the person's interface says so");
    let nothing = json!({"files": [], "commands": [], "experts": 0});
    let events = talk.emit("person", ce::EXTERNAL_INPUT, arrival(true, nothing));
    assert_eq!(events.len(), 1, "there is nothing to tell");
    let parts = "1 file is different now, 60 commands ran, 1 expert worked";
    for (is_new, expected) in [
        (
            true,
            format!(
                "This conversation goes on from an earlier point. After it, {parts}. That is not \
                 undone."
            ),
        ),
        (
            false,
            format!(
                "The user was in another conversation that goes on from an earlier point of this \
                 one. There, {parts}."
            ),
        ),
    ] {
        let events = talk.emit("person", ce::EXTERNAL_INPUT, arrival(is_new, done.clone()));
        let kinds: Vec<_> = events.iter().map(|e| e.event_type.as_str()).collect();
        assert_eq!(kinds, [ce::EXTERNAL_INPUT, ce::WAKE], "nothing is undone");
        let note = &events[1].payload;
        assert_eq!(note["quiet"], true);
        assert_eq!(note["summary"], expected);
        let named = note["body"]["commands"].as_array().unwrap();
        assert_eq!((named.len(), &named[50]), (51, &json!("and 10 more")));
    }
}
