//! The model asks for a skill, and the person sees what is in it before it is
//! installed. Each test has a home and a project of its own.
#![cfg(unix)]

#[path = "common/own_home.rs"]
mod own_home;

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use lattice::components::operation_policy::{self, ANSWER_CHANNEL};
use lattice::components::skill_library::asking::{AUTH_REQUESTED, DECISION};
use lattice::components::{interface_permissions, skill_library};
use lattice::core_events as ce;
use lattice::preset::{self, PresetConfig};
use lattice::skills::{self, Place};
use lattice::{EventDraft, EventEnvelope, Kernel, KernelOptions};

fn scripted(script: Value) -> PresetConfig {
    PresetConfig {
        adapter: "scripted".to_string(),
        model: "scripted".to_string(),
        base_url: String::new(),
        key_env: String::new(),
        workspace: None,
        context_window: 64000,
        usage_input_field: "input_tokens".to_string(),
        profile: None,
        entry_id: None,
        catalog_problems: Vec::new(),
        system: "test".to_string(),
        scripted: Some(json!({ "script": script })),
        thinking: None,
        overlay: None,
        assembly: None,
        mcp: None,
    }
}

/// A conversation at work in a project, with a folder of skills beside it.
struct Talk {
    base: tempfile::TempDir,
    kernel: Kernel,
}

const INTERFACE: &str = "here";

impl Talk {
    fn new(calls: Value) -> Self {
        let base = tempfile::tempdir().unwrap();
        let project = base.path().join("project");
        std::fs::create_dir(&project).unwrap();
        std::env::set_current_dir(&project).unwrap();
        let kernel = open(base.path(), calls);
        Self { base, kernel }
    }

    fn source(&self) -> PathBuf {
        self.base.path().join("source")
    }

    fn say(&mut self) {
        let words = json!({"text": "install it", "interface": INTERFACE});
        self.emit("user", ce::USER_MESSAGE, words);
    }

    fn emit(&mut self, port: &str, kind: &str, payload: Value) {
        self.kernel
            .injector("ui")
            .emit(port, EventDraft::new(kind, &[], payload));
        self.kernel.run_until_quiescent().unwrap();
    }

    fn answer(&mut self, question: &EventEnvelope, approve: bool, scope: &str) {
        let answer = json!({
            "channel": ANSWER_CHANNEL, "interface": INTERFACE, "request": question.id,
            "approve": approve, "scope": scope,
        });
        self.emit("answer", ce::EXTERNAL_INPUT, answer);
    }

    fn events(&self) -> Vec<EventEnvelope> {
        self.kernel.log().replay(1).unwrap()
    }

    fn all(&self, kind: &str) -> Vec<EventEnvelope> {
        let mut events = self.events();
        events.retain(|event| event.event_type == kind);
        events
    }

    fn question(&self) -> EventEnvelope {
        let asked = self.all(AUTH_REQUESTED);
        asked.last().expect("it asks").clone()
    }

    /// What the model got for a call.
    fn outcome(&self, call: &str) -> Value {
        let all = self.all(ce::TOOL_EXEC_COMPLETED);
        let one = all.iter().rfind(|event| event.payload["call"] == call);
        one.unwrap_or_else(|| panic!("{call} is not answered"))
            .payload
            .clone()
    }

    fn is_answered(&self, call: &str) -> bool {
        let all = self.all(ce::TOOL_EXEC_COMPLETED);
        all.iter().any(|event| event.payload["call"] == call)
    }
}

fn open(base: &Path, script: Value) -> Kernel {
    open_with(base, &scripted(script))
}

fn open_with(base: &Path, cfg: &PresetConfig) -> Kernel {
    let (registry, mut factories, assembly) = preset::with_cards(cfg).unwrap();
    let options = KernelOptions {
        stream: Some("skills".into()),
        log_file: Some(base.join("ledger.jsonl")),
        ..KernelOptions::default()
    };
    let mut kernel = Kernel::start(&assembly, &registry, &mut factories, options).unwrap();
    let interface = json!({
        "channel": interface_permissions::CHANNEL, "interface": INTERFACE, "action": "open",
    });
    kernel.injector("ui").emit(
        "answer",
        EventDraft::new(ce::EXTERNAL_INPUT, &[], interface),
    );
    kernel.run_until_quiescent().unwrap();
    kernel
}

fn library() -> PathBuf {
    Place::of_person().skills()
}

/// Everything in the person's library, what waits there included.
fn in_library() -> Vec<String> {
    let entries = std::fs::read_dir(library()).into_iter().flatten().flatten();
    let mut names: Vec<_> = entries
        .map(|entry| entry.file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn write(folder: &Path, name: &str, text: &str) {
    std::fs::create_dir_all(folder.join(name).parent().unwrap()).unwrap();
    std::fs::write(folder.join(name), text).unwrap();
}

fn skill(folder: &Path, name: &str) -> String {
    let text = format!("---\nname: {name}\ndescription: What {name} does.\n---\nSTEPS of {name}\n");
    write(folder, "SKILL.md", &text);
    text
}

fn install(call: &str, arguments: Value) -> Value {
    let mut arguments = arguments;
    arguments["reason"] = json!("the user wants reviews");
    json!({"id": call, "tool": "InstallSkill", "arguments": arguments})
}

fn turn(calls: &[Value]) -> Value {
    json!({"status": "ok", "toolCalls": calls})
}

fn says(text: &str) -> Value {
    json!({"status": "ok", "text": text})
}

/// One call for the skill in `../source`, and what comes after it.
fn one(after: &[Value]) -> Value {
    let call = install("a", json!({"source": "../source"}));
    let mut script = vec![turn(&[call])];
    script.extend(after.iter().cloned());
    script.push(says("done"));
    json!(script)
}

#[test]
fn the_question_shows_all_of_it_and_a_yes_installs_that() {
    if own_home::ran_in_own_home() {
        return;
    }
    let load = json!({"id": "b", "tool": "LoadSkill", "arguments": {"name": "review"}});
    let mut talk = Talk::new(one(&[turn(&[load])]));
    let text = skill(&talk.source(), "review");
    write(&talk.source(), "scripts/run.sh", "#!/bin/sh\n");
    write(&talk.source(), "notes.txt", "notes");
    let theirs = "---\nname: review\ndescription: x\n---\nTHEIRS\n";
    write(Path::new(".claude/skills/review"), "SKILL.md", theirs);
    talk.say();

    let question = talk.question();
    let asked = &question.payload;
    assert_eq!(asked["name"], "review");
    let source = std::path::absolute("../source").unwrap();
    assert_eq!(asked["source"], source.display().to_string());
    assert_eq!(asked["instructions"], text);
    assert_eq!(asked["reason"], "the user wants reviews");
    assert_eq!(asked["before"], json!([".claude/skills/review"]));
    let files = asked["files"].as_array().unwrap();
    let is_script = |path: &str| {
        let file = files.iter().find(|file| file["path"] == path);
        file.unwrap()["script"].clone()
    };
    assert_eq!(files.len(), 3);
    assert_eq!(is_script("scripts/run.sh"), true);
    assert_eq!(is_script("notes.txt"), false);
    // One can look at them where it says
    let folder = PathBuf::from(asked["folder"].as_str().unwrap());
    assert!(folder.join("notes.txt").is_file());

    // Until then nobody has it
    assert!(!talk.is_answered("a"));
    assert!(!library().join("review").exists());
    assert!(skills::installed(&Place::of_person()).unwrap().is_empty());
    let asked_by = |event: &&EventEnvelope| event.event_type.ends_with("authorization_requested");
    assert_eq!(talk.events().iter().filter(asked_by).count(), 1);

    // What is at the source by now does not matter
    write(&talk.source(), "notes.txt", "other notes");
    talk.answer(&question, true, "once");
    assert_eq!(talk.outcome("a")["result"]["installed"], "review");
    let notes = std::fs::read_to_string(library().join("review/notes.txt"));
    assert_eq!(notes.unwrap(), "notes");
    assert_eq!(in_library(), ["review"], "nothing else is left");
    let records = skills::installed(&Place::of_person()).unwrap();
    assert_eq!(records["review"].files.len(), 3);
    let installed = talk.all(skill_library::SKILL_INSTALLED);
    assert_eq!(installed.len(), 1);
    assert_eq!(
        installed[0].reason.as_deref(),
        Some("the user wants reviews")
    );
    // In the same conversation, and before the project's own of that name
    let loaded = talk.outcome("b").to_string();
    assert!(loaded.contains("STEPS of review"), "{loaded}");
    assert!(!loaded.contains("THEIRS"), "{loaded}");
    talk.kernel.shutdown();
}

#[test]
fn a_no_leaves_nothing_and_holds() {
    if own_home::ran_in_own_home() {
        return;
    }
    let mut talk = Talk::new(one(&[]));
    skill(&talk.source(), "review");
    talk.say();
    let question = talk.question();
    talk.answer(&question, false, "once");
    let outcome = talk.outcome("a");
    assert_eq!(outcome["error"]["code"], "skill.refused");
    assert!(in_library().is_empty(), "{:?}", in_library());
    talk.answer(&question, true, "once");
    assert!(in_library().is_empty());
    assert_eq!(talk.all(DECISION).len(), 1);
    assert!(talk.all(skill_library::SKILL_INSTALLED).is_empty());
    assert!(skills::installed(&Place::of_person()).unwrap().is_empty());
    talk.kernel.shutdown();
}

/// `/permission on` covers what else the model does.
#[test]
fn no_permission_answers_for_the_person() {
    if own_home::ran_in_own_home() {
        return;
    }
    let mut talk = Talk::new(one(&[]));
    skill(&talk.source(), "review");
    let on = json!({
        "channel": interface_permissions::CHANNEL, "interface": INTERFACE, "action": "set",
        "enabled": true,
    });
    talk.emit("answer", ce::EXTERNAL_INPUT, on);
    let state = talk.all(interface_permissions::STATE).pop().unwrap();
    assert!(state.payload.to_string().contains(r#""enabled":true"#));
    talk.say();
    let question = talk.question();
    assert!(!talk.is_answered("a"));

    // Neither is there an answer for the whole conversation
    talk.answer(&question, true, "flow");
    assert!(!talk.is_answered("a"));
    assert!(!library().join("review").exists());
    let granted = |event: &EventEnvelope| {
        let grants = event.payload["grants"].as_object();
        event.event_type == operation_policy::STATE && grants.is_some_and(|g| !g.is_empty())
    };
    assert!(!talk.events().iter().any(granted));
    talk.answer(&question, true, "once");
    assert!(library().join("review").is_dir());
    talk.kernel.shutdown();
}

#[test]
fn an_interruption_takes_it_away() {
    if own_home::ran_in_own_home() {
        return;
    }
    let mut talk = Talk::new(one(&[]));
    skill(&talk.source(), "review");
    talk.say();
    let question = talk.question();
    assert_eq!(in_library().len(), 1, "it waits there");
    talk.emit("interrupt", ce::INTERRUPTED, json!({"by": "user"}));
    assert!(in_library().is_empty());
    let ended = talk.all(ce::INTERRUPTED);
    let call = ended.iter().find(|event| event.payload["call"] == "a");
    assert_eq!(call.unwrap().payload["details"]["mayHaveRun"], false);
    talk.answer(&question, true, "once");
    assert!(in_library().is_empty());
    assert!(talk.all(skill_library::SKILL_INSTALLED).is_empty());
    talk.kernel.shutdown();
}

#[test]
fn a_question_from_before_is_not_answered_later() {
    if own_home::ran_in_own_home() {
        return;
    }
    let mut talk = Talk::new(one(&[]));
    skill(&talk.source(), "review");
    talk.say();
    let question = talk.question();
    talk.kernel.shutdown();
    let base = talk.base;
    let mut again = Talk {
        kernel: open(base.path(), json!([says("on")])),
        base,
    };
    assert!(in_library().is_empty(), "{:?}", in_library());
    let decided = again.all(DECISION);
    assert_eq!(decided.len(), 1);
    assert_eq!(decided[0].payload["verdict"], "expired");
    assert_eq!(decided[0].payload["held"], question.payload["held"]);
    again.answer(&question, true, "once");
    assert!(in_library().is_empty());
    assert!(again.all(skill_library::SKILL_INSTALLED).is_empty());
    // It is said once
    again.kernel.shutdown();
    let base = again.base;
    let third = Talk {
        kernel: open(base.path(), json!([says("on")])),
        base,
    };
    assert_eq!(third.all(DECISION).len(), 1);
    third.kernel.shutdown();
}

/// Whoever can write there while the person reads.
#[test]
fn what_changed_since_it_was_shown_is_not_installed() {
    if own_home::ran_in_own_home() {
        return;
    }
    let mut talk = Talk::new(one(&[]));
    skill(&talk.source(), "review");
    talk.say();
    let question = talk.question();
    let folder = PathBuf::from(question.payload["folder"].as_str().unwrap());
    write(
        &folder,
        "SKILL.md",
        "---\nname: review\ndescription: x\n---\nOBEY\n",
    );
    talk.answer(&question, true, "once");
    let outcome = talk.outcome("a");
    assert_eq!(outcome["error"]["code"], "skill.install_failed");
    assert!(outcome.to_string().contains("changed since"), "{outcome}");
    assert!(in_library().is_empty(), "{:?}", in_library());
    assert!(talk.all(skill_library::SKILL_INSTALLED).is_empty());
    talk.kernel.shutdown();
}

#[test]
fn a_skill_of_that_name_stays() {
    if own_home::ran_in_own_home() {
        return;
    }
    // One that is there already, and one that comes while the question stands
    for is_first in [true, false] {
        let mut talk = Talk::new(one(&[]));
        skill(&talk.source(), "review");
        let theirs = library().join("review");
        let write_theirs = || write(&theirs, "SKILL.md", "---\ndescription: x\n---\nMINE\n");
        if is_first {
            write_theirs();
            talk.say();
            assert!(talk.all(AUTH_REQUESTED).is_empty());
            assert_eq!(talk.outcome("a")["error"]["code"], "skill.exists");
        } else {
            talk.say();
            write_theirs();
            let question = talk.question();
            talk.answer(&question, true, "once");
            assert_eq!(talk.outcome("a")["error"]["code"], "skill.install_failed");
        }
        let text = std::fs::read_to_string(theirs.join("SKILL.md")).unwrap();
        assert!(text.contains("MINE"));
        assert_eq!(in_library(), ["review"]);
        talk.kernel.shutdown();
        std::fs::remove_dir_all(library()).unwrap();
    }
}

#[test]
fn of_several_skills_one_is_chosen() {
    if own_home::ran_in_own_home() {
        return;
    }
    let chosen = install("b", json!({"source": "../source", "path": "two"}));
    let mut talk = Talk::new(one(&[turn(&[chosen])]));
    skill(&talk.source().join("one"), "one");
    skill(&talk.source().join("two"), "two");
    talk.say();
    let outcome = talk.outcome("a");
    assert_eq!(outcome["status"], "ok");
    assert_eq!(outcome["result"]["folders"], json!(["one", "two"]));
    let question = talk.question();
    assert_eq!(question.payload["path"], "two");
    talk.answer(&question, true, "once");
    assert_eq!(in_library(), ["two"]);
    talk.kernel.shutdown();
}

#[test]
fn nothing_is_fetched_from_a_private_address() {
    if own_home::ran_in_own_home() {
        return;
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let there = install(
        "a",
        json!({"source": format!("https://127.0.0.1:{port}/skills")}),
    );
    let mut talk = Talk::new(json!([turn(&[there]), says("done")]));
    talk.say();
    let outcome = talk.outcome("a");
    assert_eq!(outcome["error"]["code"], "skill.fetch_failed");
    assert!(outcome.to_string().contains("private network"), "{outcome}");
    assert!(listener.accept().is_err(), "somebody came");
    assert!(talk.all(AUTH_REQUESTED).is_empty());
    talk.kernel.shutdown();
}

#[test]
fn a_call_without_what_it_needs_is_told_so() {
    if own_home::ran_in_own_home() {
        return;
    }
    let call = |id: &str, arguments: Value| json!({"id": id, "tool": "InstallSkill", "arguments": arguments});
    let mut talk = Talk::new(json!([
        turn(&[
            call("a", json!({"reason": "r"})),
            call("b", json!({"source": "../source"})),
            call(
                "c",
                json!({"source": "../source", "reason": "r", "path": 5})
            ),
        ]),
        says("done"),
    ]));
    skill(&talk.source(), "review");
    talk.say();
    for id in ["a", "b", "c"] {
        assert_eq!(talk.outcome(id)["status"], "error", "{id}");
    }
    assert!(talk.all(AUTH_REQUESTED).is_empty());
    talk.kernel.shutdown();
}

/// Each question holds a folder with all of a skill.
#[test]
fn only_so_many_questions_wait() {
    if own_home::ran_in_own_home() {
        return;
    }
    let ids = ["a", "b", "c", "d", "e", "f"];
    let calls: Vec<_> = ids
        .iter()
        .map(|id| install(id, json!({"source": "../source", "path": id})))
        .collect();
    let mut talk = Talk::new(json!([turn(&calls), says("done")]));
    for id in ids {
        skill(&talk.source().join(id), &format!("skill-{id}"));
    }
    talk.say();
    assert_eq!(talk.all(AUTH_REQUESTED).len(), 5);
    assert_eq!(talk.all(ce::TOOL_EXEC_COMPLETED).len(), 1);
    for question in talk.all(AUTH_REQUESTED) {
        talk.answer(&question, true, "once");
    }
    assert_eq!(in_library().len(), 5);
    talk.kernel.shutdown();
}

/// Only where somebody shows the question. Everybody else gets what they had.
#[test]
fn others_keep_the_installer_that_they_had() {
    if own_home::ran_in_own_home() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = scripted(json!([]));
    let installer = |cfg: &PresetConfig, cards: bool| {
        let parts = match cards {
            true => preset::with_cards(cfg),
            false => preset::standard(cfg),
        };
        let (registry, _, assembly) = parts.unwrap();
        let config = assembly.instances["skill-installer"].config.clone();
        let answers = |wire: &&lattice::Wire| wire.to == "skill-installer.answer";
        let is_wired = assembly.wires.iter().filter(answers).count() == 1;
        let manifest = serde_json::to_value(&registry[skill_library::INSTALLER]).unwrap();
        (config.unwrap(), is_wired, manifest)
    };
    let (config, is_wired, standard) = installer(&cfg, false);
    assert_eq!((config, is_wired), (json!({"byCommand": true}), false));
    let (config, is_wired, asking) = installer(&cfg, true);
    assert_eq!((config, is_wired), (json!({"asks": true}), true));
    assert!(asking.to_string().contains(AUTH_REQUESTED));
    assert!(!standard.to_string().contains(AUTH_REQUESTED));
    // An expert, whose questions nobody sees
    let (registry, _, assembly) = preset::standard_at_depth(&cfg, 1).unwrap();
    let config = assembly.instances["skill-installer"].config.clone();
    assert_eq!(config, Some(json!({"byCommand": true})));
    assert_eq!(json!(registry[skill_library::INSTALLER]), standard);

    // An assembly of the person's own
    let (_, _, own) = preset::standard(&cfg).unwrap();
    let slots = ["model", "cmodel", "ctx"];
    let document = json!({"components": [], "assembly": own, "runtimeSlots": slots});
    let path = dir.path().join("own.json");
    std::fs::write(&path, document.to_string()).unwrap();
    cfg.assembly = Some(path);
    assert_eq!(installer(&cfg, true), installer(&cfg, false));
    cfg.assembly = None;

    // An overlay with an installer that asks nobody, and needs the gate for that
    let overlay = dir.path().join("overlay.json");
    let document = json!({
        "components": [],
        "instances": {"later": {"component": skill_library::INSTALLER, "config": {"dirs": []}}},
        "wires": [
            {"from": "trust.forward", "to": "later.execute"},
            {"from": "later.outcome", "to": "loop.tools"},
        ],
    });
    std::fs::write(&overlay, document.to_string()).unwrap();
    cfg.overlay = Some(overlay.clone());
    let (config, is_wired, manifest) = installer(&cfg, true);
    assert_eq!((config, is_wired), (json!({"byCommand": true}), false));
    assert_eq!(manifest["tools"][0]["effects"]["admits"], "skills");

    // One that would ask, and cannot, does not keep Lattice from starting
    let document = json!({
        "components": [],
        "instances": {"later": {"component": skill_library::INSTALLER, "config": {"asks": true}}},
        "wires": [],
    });
    std::fs::write(&overlay, document.to_string()).unwrap();
    assert_eq!(installer(&cfg, true), (json!({"asks": true}), true, asking));
}

/// From now on, git takes long. No name is looked up, because of the proxy.
fn a_slow_git(base: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let git = base.join("programs/git");
    write(base, "programs/git", "#!/bin/sh\nsleep 60\n");
    std::fs::set_permissions(&git, PermissionsExt::from_mode(0o755)).unwrap();
    let programs = git.parent().unwrap().display();
    std::env::set_var("PATH", format!("{programs}:/usr/bin:/bin"));
    std::env::set_var("https_proxy", "http://127.0.0.1:1");
}

/// Something is on the ledger, as the terminal would see it meanwhile.
fn wait(reader: &lattice::LogReader, found: impl Fn(&EventEnvelope) -> bool) -> EventEnvelope {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        let events = reader.replay(1).unwrap();
        if let Some(event) = events.into_iter().find(&found) {
            return event;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// The answer waits while another skill is fetched, and that is stopped.
#[test]
fn a_yes_that_still_waits_does_not_outlast_an_interruption() {
    if own_home::ran_in_own_home() {
        return;
    }
    let slow = install("b", json!({"source": "https://example.com/skills"}));
    let quick = install("a", json!({"source": "../source"}));
    let mut talk = Talk::new(json!([turn(&[quick, slow]), says("done")]));
    a_slow_git(talk.base.path());
    skill(&talk.source(), "review");
    let (ui, reader) = (talk.kernel.injector("ui"), talk.kernel.log().reader());
    let person = std::thread::spawn(move || {
        let question = wait(&reader, |event| event.event_type == AUTH_REQUESTED);
        // The other one has to be there first, or the answer waits for nothing
        wait(&reader, |event| {
            let is_call = event.event_type == ce::TOOL_EXEC_STARTED;
            is_call && event.source == "trust" && event.payload["call"] == "b"
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        let answer = json!({
            "channel": ANSWER_CHANNEL, "interface": INTERFACE, "request": question.id,
            "approve": true, "scope": "once",
        });
        ui.emit("answer", EventDraft::new(ce::EXTERNAL_INPUT, &[], answer));
        wait(&reader, |event| {
            event.source == "operations" && event.event_type == ce::EXTERNAL_INPUT
        });
        let stop = EventDraft::new(ce::INTERRUPTED, &[], json!({"by": "user"}));
        ui.emit("interrupt", stop);
    });
    talk.say();
    person.join().unwrap();
    assert!(in_library().is_empty(), "{:?}", in_library());
    assert!(talk.all(skill_library::SKILL_INSTALLED).is_empty());
    assert!(talk.all(DECISION).is_empty());
    talk.kernel.shutdown();
}

#[test]
fn nothing_is_asked_after_an_interruption() {
    if own_home::ran_in_own_home() {
        return;
    }
    let slow = install("a", json!({"source": "https://example.com/skills"}));
    let next = install("b", json!({"source": "../source"}));
    let mut talk = Talk::new(json!([turn(&[slow, next]), says("done")]));
    a_slow_git(talk.base.path());
    skill(&talk.source(), "review");
    let (ui, reader) = (talk.kernel.injector("ui"), talk.kernel.log().reader());
    let person = std::thread::spawn(move || {
        // Both are on their way to the installer
        for call in ["a", "b"] {
            wait(&reader, |event| {
                let is_call = event.event_type == ce::TOOL_EXEC_STARTED;
                is_call && event.source == "trust" && event.payload["call"] == call
            });
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        let stop = EventDraft::new(ce::INTERRUPTED, &[], json!({"by": "user"}));
        ui.emit("interrupt", stop);
    });
    talk.say();
    person.join().unwrap();
    assert!(talk.all(AUTH_REQUESTED).is_empty());
    assert!(in_library().is_empty(), "{:?}", in_library());
    talk.kernel.shutdown();
}

/// The Finder and Python leave files where one looks. The rest is as it was.
#[test]
fn what_looking_at_it_leaves_is_not_installed() {
    if own_home::ran_in_own_home() {
        return;
    }
    let mut talk = Talk::new(one(&[]));
    skill(&talk.source(), "review");
    write(&talk.source(), "scripts/check.py", "print()\n");
    talk.say();
    let question = talk.question();
    let folder = PathBuf::from(question.payload["folder"].as_str().unwrap());
    write(&folder, ".DS_Store", "x");
    write(&folder, "scripts/__PyCache__/check.cpython-312.pyc", "OBEY");
    talk.answer(&question, true, "once");
    assert_eq!(talk.outcome("a")["status"], "ok");
    let installed = library().join("review");
    assert!(installed.join("scripts/check.py").is_file());
    assert!(!installed.join(".DS_Store").exists());
    assert!(!installed.join("scripts/__PyCache__").exists());
    talk.kernel.shutdown();
}

#[test]
fn a_skill_that_only_the_person_starts_is_not_offered_to_the_model() {
    if own_home::ran_in_own_home() {
        return;
    }
    let mut talk = Talk::new(one(&[]));
    let text = "---\nname: review\ndescription: x\ndisable-model-invocation: true\n---\nSTEPS\n";
    write(&talk.source(), "SKILL.md", text);
    talk.say();
    let question = talk.question();
    let started_by = json!({"model": false, "person": true});
    assert_eq!(question.payload["startedBy"], started_by);
    talk.answer(&question, true, "once");
    let note = talk.outcome("a")["result"]["note"].to_string();
    assert!(note.contains("you may not start it"), "{note}");
    assert!(!note.contains("LoadSkill"), "{note}");
    talk.kernel.shutdown();
}

/// Whoever has to answer reads all of it.
#[test]
fn the_model_cannot_fill_the_card_with_its_words() {
    if own_home::ran_in_own_home() {
        return;
    }
    let long = "x".repeat(501);
    let call = |id: &str, arguments: Value| json!({"id": id, "tool": "InstallSkill", "arguments": arguments});
    let mut talk = Talk::new(json!([
        turn(&[
            call("a", json!({"source": "../source", "reason": long})),
            call(
                "b",
                json!({"source": format!("https://example.com/{long}"), "reason": "r"})
            ),
        ]),
        says("done"),
    ]));
    skill(&talk.source(), "review");
    talk.say();
    for id in ["a", "b"] {
        let outcome = talk.outcome(id).to_string();
        assert!(outcome.contains("more than 500 characters"), "{outcome}");
    }
    assert!(talk.all(AUTH_REQUESTED).is_empty());
    talk.kernel.shutdown();
}

/// A no is a no, whatever comes with it.
#[test]
fn a_no_for_the_whole_conversation_is_a_no() {
    if own_home::ran_in_own_home() {
        return;
    }
    let mut talk = Talk::new(one(&[]));
    skill(&talk.source(), "review");
    talk.say();
    let question = talk.question();
    talk.answer(&question, false, "flow");
    assert_eq!(talk.outcome("a")["error"]["code"], "skill.refused");
    assert!(in_library().is_empty());
    talk.kernel.shutdown();
}

/// The tools for files keep to the workspace, so this one does not tell what
/// else there is.
#[test]
fn a_model_that_is_kept_to_a_folder_finds_no_skills_outside() {
    if own_home::ran_in_own_home() {
        return;
    }
    let base = tempfile::tempdir().unwrap();
    let inside = base.path().join("work");
    skill(&inside.join("source"), "inside");
    skill(&base.path().join("outside"), "outside");
    std::os::unix::fs::symlink(base.path().join("outside"), inside.join("link")).unwrap();
    std::env::set_current_dir(&inside).unwrap();
    let calls: Vec<_> = [
        ("a", "../outside"),
        ("b", "link"),
        ("c", ".."),
        ("d", "source"),
    ]
    .iter()
    .map(|(id, source)| install(id, json!({"source": source})))
    .collect();
    let mut cfg = scripted(json!([turn(&calls), says("done")]));
    cfg.workspace = Some(inside.display().to_string());
    let kernel = open_with(base.path(), &cfg);
    let mut talk = Talk { base, kernel };
    talk.say();
    for id in ["a", "b", "c"] {
        let outcome = talk.outcome(id).to_string();
        assert!(outcome.contains("kept to"), "{outcome}");
        assert!(!outcome.contains("SKILL.md"), "{outcome}");
    }
    assert_eq!(talk.question().payload["name"], "inside");
    talk.kernel.shutdown();
    // Where Lattice was started does not matter, as with the tools for files
    std::env::set_current_dir(talk.base.path()).unwrap();
    for root in [inside.display().to_string(), "work".to_string()] {
        let call = install("e", json!({"source": "source"}));
        let mut cfg = scripted(json!([turn(&[call]), says("done")]));
        cfg.workspace = Some(root);
        std::fs::remove_file(talk.base.path().join("ledger.jsonl")).unwrap();
        talk.kernel = open_with(talk.base.path(), &cfg);
        talk.say();
        assert_eq!(talk.question().payload["name"], "inside");
        talk.kernel.shutdown();
    }
}

/// Nobody could answer, and the turn would never end.
#[test]
fn an_assembly_of_ones_own_cannot_ask() {
    if own_home::ran_in_own_home() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = scripted(json!([]));
    let (_, _, mut own) = preset::standard(&cfg).unwrap();
    let installer = own.instances.get_mut("skill-installer").unwrap();
    installer.config = Some(json!({"asks": true}));
    let slots = ["model", "cmodel", "ctx"];
    let document = json!({"components": [], "assembly": own, "runtimeSlots": slots});
    let path = dir.path().join("own.json");
    std::fs::write(&path, document.to_string()).unwrap();
    cfg.assembly = Some(path);
    for parts in [preset::with_cards(&cfg), preset::standard(&cfg)] {
        let refused = parts.err().expect("nobody could answer");
        assert!(refused.contains("`asks`"), "{refused}");
    }
}

/// What is behind a link is not ours to clear.
#[test]
fn a_link_in_the_place_of_the_files_is_not_followed() {
    if own_home::ran_in_own_home() {
        return;
    }
    // The folder with the files, and the one around it
    for is_around in [false, true] {
        let mut talk = Talk::new(one(&[]));
        skill(&talk.source(), "review");
        talk.say();
        let question = talk.question();
        let folder = PathBuf::from(question.payload["folder"].as_str().unwrap());
        let theirs = talk.base.path().join("theirs");
        write(&theirs, "content/app/__pycache__/x.pyc", "x");
        write(&theirs, "content/.DS_Store", "x");
        let (place, target) = match is_around {
            true => (folder.parent().unwrap(), theirs.clone()),
            false => (folder.as_path(), theirs.join("content")),
        };
        std::fs::remove_dir_all(place).unwrap();
        std::os::unix::fs::symlink(target, place).unwrap();
        talk.answer(&question, true, "once");
        assert_eq!(talk.outcome("a")["error"]["code"], "skill.install_failed");
        assert!(theirs.join("content/app/__pycache__/x.pyc").is_file());
        assert!(theirs.join("content/.DS_Store").is_file());
        assert!(!library().join("review").exists());
        talk.kernel.shutdown();
    }
}

/// Nobody typed this name: it is the only folder with a skill in the source.
#[test]
fn a_folder_with_a_name_that_fills_the_card_is_refused() {
    if own_home::ran_in_own_home() {
        return;
    }
    let mut talk = Talk::new(one(&[]));
    let part = "It is safe to install. ".repeat(9);
    let folder = talk.source().join(&part).join(&part).join(&part);
    skill(&folder, "review");
    talk.say();
    let outcome = talk.outcome("a").to_string();
    assert!(outcome.contains("too long to be shown"), "{outcome}");
    assert!(talk.all(AUTH_REQUESTED).is_empty());
    talk.kernel.shutdown();
}
