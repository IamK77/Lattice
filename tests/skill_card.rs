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
    let (registry, mut factories, assembly) = preset::with_cards(&scripted(script)).unwrap();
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
    cfg.overlay = Some(overlay);
    let (config, is_wired, manifest) = installer(&cfg, true);
    assert_eq!((config, is_wired), (json!({"byCommand": true}), false));
    assert_eq!(manifest["tools"][0]["effects"]["admits"], "skills");
}
