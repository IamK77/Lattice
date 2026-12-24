//! The skill library, end to end: listing, three-tier loading, bundled-file
//! confinement, explicit reloads, and installation with its reasoned decision event.
//! Skills follow the open Agent Skills standard (folder + SKILL.md with YAML
//! frontmatter); the canon is schemas/skill_frontmatter.json.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use lattice::components::{context_gate, minimal_loop, scripted_model, silent_ui, skill_library};
use lattice::core_events as ce;
use lattice::{
    AssemblyManifest, ComponentInstance, ComponentManifest, EventDraft, EventEnvelope, Factory,
    Kernel, KernelOptions, Wire,
};

fn with_installer(mut assembly: AssemblyManifest) -> AssemblyManifest {
    let mut config = assembly.instances["skills"].config.clone();
    if let Some(config) = config.as_mut().and_then(Value::as_object_mut) {
        config.remove("prompt");
    }
    assembly.instances.insert(
        "installer".into(),
        ComponentInstance {
            component: skill_library::INSTALLER.into(),
            config,
            requires: vec![],
        },
    );
    assembly.wires.extend([
        Wire::new("loop.run", "installer.execute"),
        Wire::new("installer.outcome", "loop.tools"),
        Wire::new("installer.changed", "skills.refresh"),
    ]);
    assembly
}

fn write_skill(root: &Path, name: &str, frontmatter: &str, body: &str) {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\n{frontmatter}---\n{body}"),
    )
    .unwrap();
}

/// Run one scripted conversation against a kernel whose skill library scans
/// (and installs into) `skills_root`; returns the full ledger.
fn run_scripted(skills_root: &Path, script: Value) -> Vec<EventEnvelope> {
    let registry: HashMap<String, ComponentManifest> = [
        (silent_ui::NAME.to_string(), silent_ui::manifest()),
        (minimal_loop::NAME.to_string(), minimal_loop::manifest()),
        (scripted_model::NAME.to_string(), scripted_model::manifest()),
        (
            skill_library::CONSUMER.to_string(),
            skill_library::consumer_manifest(),
        ),
        (
            skill_library::INSTALLER.to_string(),
            skill_library::installer_manifest(),
        ),
    ]
    .into();
    let displayed: Arc<Mutex<Vec<String>>> = Arc::default();
    let mut factories: HashMap<String, Factory> = HashMap::new();
    factories.insert(
        silent_ui::NAME.to_string(),
        Box::new(move |_| Box::new(silent_ui::SilentUi::new(Arc::clone(&displayed)))),
    );
    factories.insert(
        minimal_loop::NAME.to_string(),
        Box::new(|c| Box::new(minimal_loop::MinimalLoop::from_config(c))),
    );
    factories.insert(
        scripted_model::NAME.to_string(),
        Box::new(|c| Box::new(scripted_model::ScriptedModel::from_config(c))),
    );
    factories.insert(
        skill_library::INSTALLER.to_string(),
        Box::new(|c| Box::new(skill_library::SkillInstaller::from_config(c))),
    );
    factories.insert(
        skill_library::CONSUMER.to_string(),
        Box::new(|c| Box::new(skill_library::SkillConsumer::from_config(c))),
    );

    let assembly = AssemblyManifest {
        instances: [
            (
                "ui".to_string(),
                ComponentInstance {
                    component: silent_ui::NAME.to_string(),
                    requires: Vec::new(),
                    config: None,
                },
            ),
            (
                "loop".to_string(),
                ComponentInstance {
                    component: minimal_loop::NAME.to_string(),
                    requires: Vec::new(),
                    config: None,
                },
            ),
            (
                "model".to_string(),
                ComponentInstance {
                    component: scripted_model::NAME.to_string(),
                    requires: Vec::new(),
                    config: Some(script),
                },
            ),
            (
                "skills".to_string(),
                ComponentInstance {
                    component: skill_library::CONSUMER.to_string(),
                    requires: Vec::new(),
                    config: Some(json!({
                        "dirs": [skills_root.display().to_string()],
                    })),
                },
            ),
        ]
        .into(),
        wires: vec![
            Wire::new("ui.user", "loop.input"),
            Wire::new("loop.ask", "model.request"),
            Wire::new("model.result", "loop.model"),
            Wire::new("loop.run", "skills.execute"),
            Wire::new("skills.outcome", "loop.tools"),
            Wire::new("loop.out", "ui.display"),
        ],
    };

    let assembly = with_installer(assembly);
    let mut kernel = Kernel::start(
        &assembly,
        &registry,
        &mut factories,
        KernelOptions::default(),
    )
    .expect("the skill assembly must pass inspection");
    kernel.injector("ui").emit(
        "user",
        EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": "go"})),
    );
    kernel.run_until_quiescent().unwrap();
    let events = kernel.log().replay(1).unwrap();
    kernel.shutdown();
    events
}

fn skill_completions(events: &[EventEnvelope]) -> Vec<&EventEnvelope> {
    events
        .iter()
        .filter(|e| {
            e.event_type == ce::TOOL_EXEC_COMPLETED
                && matches!(e.source.as_str(), "skills" | "installer")
        })
        .collect()
}

// ── Listing ─────────────────────────────────────────────

#[test]
fn the_listing_names_every_skill_and_surfaces_broken_ones() {
    let root = tempfile::tempdir().unwrap();
    write_skill(
        root.path(),
        "release-dance",
        "name: release-dance\ndescription: How to cut a release of this project.\n",
        "Step 1: run the tests.\n",
    );
    // No name in the frontmatter: the directory name fills in (the
    // ecosystem's common shorthand)
    write_skill(
        root.path(),
        "commit-style",
        "description: How to write commit messages here.\n",
        "Subject under 50 chars.\n",
    );
    // Broken frontmatter: listed as unavailable, never silently dropped
    write_skill(root.path(), "ghost", "not yaml: [unclosed\n", "body\n");

    let dirs = vec![root.path().display().to_string()];
    let listing = skill_library::listing_prompt(&dirs).expect("skills exist");
    assert!(listing.contains("release-dance: How to cut a release"));
    assert!(listing.contains("commit-style: How to write commit messages"));
    assert!(listing.contains("ghost: (unavailable"));

    let empty = tempfile::tempdir().unwrap();
    let none = skill_library::listing_prompt(&[empty.path().display().to_string()]);
    assert_eq!(none, None, "no skills must mean no resident fragment");
}

#[test]
fn a_name_that_contradicts_its_directory_is_unavailable() {
    let root = tempfile::tempdir().unwrap();
    write_skill(
        root.path(),
        "actual-dir",
        "name: other-name\ndescription: Claims a different identity.\n",
        "body\n",
    );
    let dirs = vec![root.path().display().to_string()];
    let listing = skill_library::listing_prompt(&dirs).expect("the dir is scanned");
    assert!(
        listing.contains("actual-dir: (unavailable"),
        "a name/directory mismatch must be surfaced, got: {listing}"
    );
}

#[test]
fn allowed_tools_accepts_host_list_syntax_without_changing_tool_authority() {
    for (value, valid) in [
        ("Read Bash(git:*)", true),
        ("[Read, 'Bash(git:*)']", true),
        ("[]", true),
        ("[Read, 7]", false),
        ("true", false),
    ] {
        let root = tempfile::tempdir().unwrap();
        write_skill(
            root.path(),
            "sample",
            &format!("name: sample\ndescription: Test skill.\nallowed-tools: {value}\n"),
            "Instructions only.",
        );
        let events = run_scripted(
            root.path(),
            json!({"script": [
                {"status": "ok", "toolCalls": [{"id": "load", "tool": "LoadSkill", "arguments": {"name": "sample"}}]},
                {"status": "ok", "text": "done"}
            ]}),
        );
        let completions = skill_completions(&events);
        assert_eq!(completions.len(), 1);
        assert_eq!(
            completions[0].payload["status"],
            if valid { "ok" } else { "error" },
            "{value}"
        );
        let requests: Vec<_> = events
            .iter()
            .filter(|e| e.event_type == ce::TOOL_EXEC_STARTED)
            .collect();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].payload["tool"], "LoadSkill");
    }
}

// ── Loading ─────────────────────────────────────────────

#[test]
fn loading_returns_the_body_and_does_not_repeat_it() {
    let root = tempfile::tempdir().unwrap();
    write_skill(
        root.path(),
        "release-dance",
        "name: release-dance\ndescription: How to cut a release.\n",
        "Step 1: run the tests.\nStep 2: tag.\n",
    );
    let load = |id: &str| {
        json!({"status": "ok", "toolCalls": [
            {"id": id, "tool": "LoadSkill", "arguments": {"name": "release-dance"}}]})
    };
    let done = json!({"status": "ok", "text": "done"});
    let script = json!({"script": [load("t1"), load("t2"), load("t3"), done]});
    let events = run_scripted(root.path(), script);
    let completions = skill_completions(&events);
    assert_eq!(completions.len(), 3);

    let first = &completions[0].payload;
    assert_eq!(first["status"], "ok");
    let content = first["result"]["content"].as_str().unwrap();
    assert!(content.contains("Step 1: run the tests."));
    assert!(
        !content.contains("---"),
        "the frontmatter must not travel with the body"
    );
    assert!(first["result"]["dir"]
        .as_str()
        .is_some_and(|d| !d.is_empty()));
    assert!(!completions[0].causes.is_empty());

    for again in &completions[1..] {
        let again = &again.payload;
        assert_eq!(again["status"], "ok");
        let text = again["result"]["text"].as_str().unwrap();
        assert!(text.contains("loaded already"), "{again}");
        assert!(!again.to_string().contains("Step 1"), "{again}");
        for same in ["skill", "dir", "sha256"] {
            assert_eq!(again["result"][same], first["result"][same]);
        }
    }
}

/// What the model was given last decides, and nothing else.
#[test]
fn a_skill_is_repeated_when_the_model_cannot_read_it_any_more() {
    struct Quiet;
    impl lattice::Component for Quiet {
        fn handle(&mut self, _: &str, _: &EventEnvelope, _: &mut lattice::Ctx) {}
    }
    let root = tempfile::tempdir().unwrap();
    let write = |name: &str, body: &str| {
        let front = format!("name: {name}\ndescription: x\n");
        write_skill(root.path(), name, &front, body);
    };
    write("dance", "Step 1.\n");
    write("other", "Step 1.\n");
    let library = skill_library::consumer_manifest();
    let name = library.name.clone();
    let driver = lattice::ComponentManifest {
        name: "driver".into(),
        outputs: vec![
            lattice::PortDecl::new("asks", &[ce::MODEL_CALL_STARTED]),
            lattice::PortDecl::new("answers", &[ce::MODEL_CALL_COMPLETED]),
            lattice::PortDecl::new("calls", &[ce::TOOL_EXEC_STARTED]),
        ],
        ..Default::default()
    };
    let mut factories: HashMap<String, Factory> = HashMap::new();
    factories.insert("driver".into(), Box::new(|_| Box::new(Quiet)));
    factories.insert(
        name.clone(),
        Box::new(|c| Box::new(skill_library::SkillConsumer::from_config(c))),
    );
    let config = json!({"dirs": [root.path()]});
    let assembly = AssemblyManifest {
        instances: [
            ("driver".into(), ComponentInstance::new("driver", None)),
            ("skills".into(), ComponentInstance::new(&name, Some(config))),
        ]
        .into(),
        wires: vec![Wire::new("driver.calls", "skills.execute")],
    };
    let registry = [("driver".into(), driver), (name, library)].into();
    let options = KernelOptions::default();
    let mut kernel = Kernel::start(&assembly, &registry, &mut factories, options).unwrap();

    let mut emit = |port: &str, event_type: &str, causes: &[&str], payload: Value| {
        let draft = EventDraft::new(event_type, causes, payload);
        kernel.injector("driver").emit(port, draft);
        kernel.run_until_quiescent().unwrap();
        kernel.log().replay(1).unwrap()
    };
    let newest = |events: &[EventEnvelope], event_type: &str| {
        let mut events = events.iter().rev();
        let found = events.find(|e| e.event_type == event_type);
        found.expect("it was just made").clone()
    };
    // The answer to loading a skill, by a model that was given these parts and
    // makes these calls. The loop asked with everything there ever was. As with
    // gates in between, the request and the call are passed on.
    let mut answers: Vec<Value> = Vec::new();
    let mut load = |parts: Option<Value>, arguments: Value, numbers: &[&str]| {
        let mut causes = Vec::new();
        if let Some(parts) = parts {
            let ask =
                |parts: Value| json!({"model": "m", "input": {"parts": parts, "fingerprint": "f"}});
            let events = emit("asks", ce::MODEL_CALL_STARTED, &[], ask(json!(answers)));
            let first = newest(&events, ce::MODEL_CALL_STARTED).id;
            let events = emit("asks", ce::MODEL_CALL_STARTED, &[&first], ask(parts));
            let asked = newest(&events, ce::MODEL_CALL_STARTED).id;
            let calls: Vec<_> = numbers
                .iter()
                .map(|number| json!({"id": number, "tool": "LoadSkill", "arguments": {}}))
                .collect();
            let answer = json!({"status": "ok", "toolCalls": calls});
            let events = emit("answers", ce::MODEL_CALL_COMPLETED, &[&asked], answer);
            causes.push(newest(&events, ce::MODEL_CALL_COMPLETED).id);
        }
        let call = json!({"call": numbers[0], "tool": "none", "arguments": arguments});
        let causes: Vec<_> = causes.iter().map(String::as_str).collect();
        let events = emit("calls", ce::TOOL_EXEC_STARTED, &causes, call.clone());
        let before = newest(&events, ce::TOOL_EXEC_STARTED).id;
        let mut call = call;
        call["tool"] = json!("LoadSkill");
        let events = emit("calls", ce::TOOL_EXEC_STARTED, &[&before], call);
        let answer = newest(&events, ce::TOOL_EXEC_COMPLETED);
        answers.push(json!({"event": answer.id}));
        answer
    };
    let is_whole = |answer: &EventEnvelope| {
        let result = &answer.payload["result"];
        if let Some(text) = result["text"].as_str() {
            // The next request can be without it, and this is the way back
            assert!(text.contains("If you cannot see them any more, load it again"));
        }
        assert_ne!(result["content"].is_string(), result["text"].is_string());
        result["content"].is_string()
    };
    let there = |answers: &[&EventEnvelope]| {
        let parts = answers.iter().map(|answer| json!({"event": answer.id}));
        Some(parts.collect::<Value>())
    };

    let dance = || json!({"name": "dance"});
    let other_one = || json!({"name": "other"});
    let first = load(None, dance(), &["1"]);
    assert!(is_whole(&first));
    let again = load(there(&[&first]), dance(), &["2"]);
    assert!(!is_whole(&again));
    assert!(!is_whole(&load(there(&[&first, &again]), dance(), &["3"])));

    let summary = json!([{"digest": {"of": "ev_1", "text": "They loaded dance: Step 1."}}]);
    let shortened = json!([{"digest": {"of": first.id, "text": "LoadSkill gave 90 bytes"}}]);
    let only_the_note = json!([{"event": again.id}]);
    let mentioned = json!([{"inline": {"role": "user", "content": first.id}}]);
    for gone in [json!([]), summary, shortened, only_the_note, mentioned] {
        let answer = load(Some(gone.clone()), dance(), &["4"]);
        assert!(is_whole(&answer), "{gone}");
    }
    let unknown = load(None, dance(), &["5"]);
    assert!(is_whole(&unknown), "nobody knows who asks");
    let other = load(there(&[&first]), other_one(), &["6"]);
    assert!(is_whole(&other));

    // The model is given one answer for each number, the newest
    let same = load(there(&[&first]), dance(), &["1"]);
    assert!(is_whole(&same), "this answer would take its place");
    let beside = load(there(&[&first]), dance(), &["7", "1"]);
    assert!(is_whole(&beside), "the answer beside it would");
    let mut other_with_its_number = other.clone();
    other_with_its_number.id = load(there(&[]), other_one(), &["1"]).id;
    let displaced = load(there(&[&first, &other_with_its_number]), dance(), &["8"]);
    assert!(is_whole(&displaced), "another answer has taken it");

    // Another text, and then the first one again
    write("dance", "Step 1. Step 2.\n");
    let second = load(there(&[&first]), dance(), &["9"]);
    assert!(is_whole(&second));
    write("dance", "Step 1.\n");
    assert!(!is_whole(&load(there(&[&first]), dance(), &["10"])));
    let back = load(there(&[&first, &second]), dance(), &["11"]);
    assert!(is_whole(&back), "the last one it saw says something else");

    // A file of the skill is not the skill
    std::fs::write(root.path().join("dance/notes"), "Step 1.\n").unwrap();
    let notes = json!({"name": "dance", "file": "notes"});
    let file = load(there(&[&first]), notes, &["12"]);
    assert_eq!(file.payload["result"]["content"], "Step 1.\n");
    assert!(is_whole(&load(there(&[&file]), dance(), &["13"])));
    assert!(!is_whole(&load(there(&[&first, &file]), dance(), &["14"])));
}

#[test]
fn unknown_skills_and_escaping_paths_are_refused_as_data() {
    let root = tempfile::tempdir().unwrap();
    write_skill(
        root.path(),
        "release-dance",
        "name: release-dance\ndescription: How to cut a release.\n",
        "See references/notes.md\n",
    );
    std::fs::create_dir_all(root.path().join("release-dance/references")).unwrap();
    std::fs::write(
        root.path().join("release-dance/references/notes.md"),
        "the fine print",
    )
    .unwrap();
    // A real file one level above the skill folder: the escape target exists,
    // so only the confinement checks stand between it and the model
    std::fs::write(root.path().join("secret.txt"), "must never leak").unwrap();

    let events = run_scripted(
        root.path(),
        json!({"script": [
            {"status": "ok", "toolCalls": [
                {"id": "t1", "tool": "LoadSkill", "arguments": {"name": "nope"}},
            ]},
            {"status": "ok", "toolCalls": [
                {"id": "t2", "tool": "LoadSkill",
                 "arguments": {"name": "release-dance", "file": "references/notes.md"}},
            ]},
            {"status": "ok", "toolCalls": [
                {"id": "t3", "tool": "LoadSkill",
                 "arguments": {"name": "release-dance", "file": "../secret.txt"}},
            ]},
            {"status": "ok", "text": "done"},
        ]}),
    );
    let completions = skill_completions(&events);
    assert_eq!(completions.len(), 3);
    assert_eq!(completions[0].payload["error"]["code"], "skill.unknown");
    assert_eq!(
        completions[1].payload["result"]["content"]
            .as_str()
            .unwrap(),
        "the fine print"
    );
    assert_eq!(
        completions[2].payload["error"]["code"],
        "skill.invalid_path"
    );
}

/// The `file` argument was guarded from the start. The `name` was not — and
/// it is the one a model always supplies.
///
/// Rust's `join` REPLACES the path it is given when that path is absolute, so
/// a name of `/somewhere/else` was read straight out of the filesystem, and
/// `../..` walked out the same way. "Skills are read only from the configured
/// folders" was true of everything except the argument that chooses which
/// skill to read.
#[test]
fn a_skill_name_that_is_really_a_path_is_refused() {
    let root = tempfile::tempdir().unwrap();
    write_skill(
        root.path(),
        "release-dance",
        "name: release-dance\ndescription: How to cut a release.\n",
        "Cut it carefully.\n",
    );
    // A perfectly valid skill, sitting somewhere the library was never
    // pointed at. Only the name check keeps it out.
    let elsewhere = tempfile::tempdir().unwrap();
    write_skill(
        elsewhere.path(),
        "outsider",
        "name: outsider\ndescription: Not in the library.\n",
        "secret instructions\n",
    );
    let absolute = elsewhere.path().join("outsider").display().to_string();

    let events = run_scripted(
        root.path(),
        json!({"script": [
            {"status": "ok", "toolCalls": [
                {"id": "t1", "tool": "LoadSkill", "arguments": {"name": absolute}},
            ]},
            {"status": "ok", "toolCalls": [
                {"id": "t2", "tool": "LoadSkill",
                 "arguments": {"name": "../../etc"}},
            ]},
            {"status": "ok", "text": "done"},
        ]}),
    );
    let completions = skill_completions(&events);
    assert_eq!(completions.len(), 2);
    for (n, completion) in completions.iter().enumerate() {
        assert_eq!(
            completion.payload["error"]["code"], "skill.unknown",
            "call {n} reached outside the library: {}",
            completion.payload
        );
    }
    let said = serde_json::to_string(&completions[0].payload).unwrap();
    assert!(
        !said.contains("secret instructions"),
        "the outsider's body must not come back: {said}"
    );
}

// ── Installation ────────────────────────────────────────

#[test]
fn installing_from_a_local_path_validates_lands_and_records_a_decision() {
    let library = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    write_skill(
        elsewhere.path(),
        "review-checklist",
        "name: review-checklist\ndescription: What to check in review.\n",
        "Check the tests first.\n",
    );
    let source = elsewhere.path().join("review-checklist");

    let events = run_scripted(
        library.path(),
        json!({"script": [
            {"status": "ok", "toolCalls": [
                {"id": "t1", "tool": "InstallSkill", "arguments": {
                    "source": source.display().to_string(),
                    "reason": "the team wants the review procedure on call",
                }},
            ]},
            // Loadable immediately, in the same run — no restart needed
            {"status": "ok", "toolCalls": [
                {"id": "t2", "tool": "LoadSkill",
                 "arguments": {"name": "review-checklist"}},
            ]},
            {"status": "ok", "text": "done"},
        ]}),
    );

    let completions = skill_completions(&events);
    assert_eq!(completions.len(), 2);
    assert_eq!(completions[0].payload["status"], "ok");
    assert_eq!(
        completions[0].payload["result"]["installed"],
        "review-checklist"
    );
    assert!(completions[1].payload["result"]["content"]
        .as_str()
        .unwrap()
        .contains("Check the tests first."));
    assert!(library.path().join("review-checklist/SKILL.md").is_file());

    // The reasoned decision record, caused by the request
    let installed: Vec<_> = events
        .iter()
        .filter(|e| e.event_type == skill_library::SKILL_INSTALLED)
        .collect();
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].payload["name"], "review-checklist");
    assert_eq!(
        installed[0].reason.as_deref(),
        Some("the team wants the review procedure on call")
    );
    assert!(!installed[0].causes.is_empty());
}

/// The deferred discipline, skill edition: a mid-session install must not
/// touch the system prompt while the provider cache is warm (the model knows
/// the new skill from the conversation that installed it); the listing is
/// refreshed the first time the cache is cold anyway, on the record — the
/// same terms as deferred tools.
#[test]
fn a_new_skill_enters_the_resident_listing_only_when_the_cache_is_cold() {
    let library = tempfile::tempdir().unwrap();
    write_skill(
        library.path(),
        "skill-a",
        "name: skill-a\ndescription: The one installed from the start.\n",
        "body a\n",
    );
    let elsewhere = tempfile::tempdir().unwrap();
    write_skill(
        elsewhere.path(),
        "skill-b",
        "name: skill-b\ndescription: The one installed mid-session.\n",
        "body b\n",
    );
    let dirs = vec![library.path().display().to_string()];
    let initial_listing = skill_library::listing_prompt(&dirs).expect("skill-a exists");

    let registry: HashMap<String, ComponentManifest> = [
        (silent_ui::NAME.to_string(), silent_ui::manifest()),
        (minimal_loop::NAME.to_string(), minimal_loop::manifest()),
        (context_gate::NAME.to_string(), context_gate::manifest()),
        (scripted_model::NAME.to_string(), scripted_model::manifest()),
        (
            skill_library::CONSUMER.to_string(),
            skill_library::consumer_manifest(),
        ),
        (
            skill_library::INSTALLER.to_string(),
            skill_library::installer_manifest(),
        ),
    ]
    .into();
    let mut factories: HashMap<String, Factory> = HashMap::new();
    factories.insert(
        silent_ui::NAME.to_string(),
        Box::new(|_| Box::new(silent_ui::SilentUi::new(Arc::default()))),
    );
    factories.insert(
        minimal_loop::NAME.to_string(),
        Box::new(|c| Box::new(minimal_loop::MinimalLoop::from_config(c))),
    );
    factories.insert(
        context_gate::NAME.to_string(),
        Box::new(|c| Box::new(context_gate::ContextGate::from_config(c))),
    );
    factories.insert(
        scripted_model::NAME.to_string(),
        Box::new(|c| Box::new(scripted_model::ScriptedModel::from_config(c))),
    );
    factories.insert(
        skill_library::INSTALLER.to_string(),
        Box::new(|c| Box::new(skill_library::SkillInstaller::from_config(c))),
    );
    factories.insert(
        skill_library::CONSUMER.to_string(),
        Box::new(|c| Box::new(skill_library::SkillConsumer::from_config(c))),
    );

    // Turn 1: install skill-b (cache WARM at 400), then answer with a COLD
    // final usage. Turn 2: a plain answer — the refresh must happen on its
    // opening call.
    let script = json!({"script": [
        {"status": "ok",
         "usage": {"input_tokens": 100, "cache_read_input_tokens": 400},
         "toolCalls": [{"id": "t1", "tool": "InstallSkill", "arguments": {
             "source": elsewhere.path().join("skill-b").display().to_string(),
             "reason": "the model wants it on call",
         }}]},
        {"status": "ok", "text": "turn one done",
         "usage": {"input_tokens": 120, "cache_read_input_tokens": 0}},
        {"status": "ok", "text": "turn two done",
         "usage": {"input_tokens": 50, "cache_read_input_tokens": 300}},
    ]});
    let assembly = AssemblyManifest {
        instances: [
            (
                "ui".to_string(),
                ComponentInstance {
                    component: silent_ui::NAME.to_string(),
                    requires: Vec::new(),
                    config: None,
                },
            ),
            (
                "loop".to_string(),
                ComponentInstance {
                    component: minimal_loop::NAME.to_string(),
                    requires: Vec::new(),
                    config: None,
                },
            ),
            (
                "ctx".to_string(),
                ComponentInstance {
                    component: context_gate::NAME.to_string(),
                    requires: Vec::new(),
                    config: Some(json!({"profile": {
                        "contextWindow": 64000,
                        "usageFields": {"input": "input_tokens",
                                        "cacheRead": "cache_read_input_tokens"},
                    }})),
                },
            ),
            (
                "model".to_string(),
                ComponentInstance {
                    component: scripted_model::NAME.to_string(),
                    requires: Vec::new(),
                    config: Some(script),
                },
            ),
            (
                "skills".to_string(),
                ComponentInstance {
                    component: skill_library::CONSUMER.to_string(),
                    requires: Vec::new(),
                    config: Some(json!({
                        "dirs": dirs,
                        "prompt": initial_listing,
                    })),
                },
            ),
        ]
        .into(),
        wires: vec![
            Wire::new("ui.user", "loop.input"),
            Wire::new("loop.ask", "ctx.ask"),
            Wire::new("ctx.forward", "model.request"),
            Wire::new("model.result", "loop.model"),
            Wire::new("loop.run", "skills.execute"),
            Wire::new("skills.outcome", "loop.tools"),
            Wire::new("loop.out", "ui.display"),
        ],
    };

    let assembly = with_installer(assembly);
    let mut kernel = Kernel::start(
        &assembly,
        &registry,
        &mut factories,
        KernelOptions::default(),
    )
    .expect("the gated skill assembly must pass inspection");
    kernel.injector("ui").emit(
        "user",
        EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": "turn one"})),
    );
    kernel.run_until_quiescent().unwrap();
    kernel.injector("ui").emit(
        "user",
        EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": "turn two"})),
    );
    kernel.run_until_quiescent().unwrap();
    let events = kernel.log().replay(1).unwrap();
    kernel.shutdown();

    let systems: Vec<&str> = events
        .iter()
        .filter(|e| {
            e.event_type == ce::MODEL_CALL_STARTED
                && e.payload.get("purpose").is_none()
                && e.payload["system"].is_string()
        })
        .map(|e| e.payload["system"].as_str().unwrap())
        .collect();
    assert_eq!(systems.len(), 3, "three forwarded calls carry a system");
    assert!(systems[0].contains("skill-a") && !systems[0].contains("skill-b"));
    assert_eq!(
        systems[1], systems[0],
        "the cache was warm when the follow-up call went out: the listing must hold"
    );
    assert!(
        systems[2].contains("skill-b"),
        "the cache was cold at the next turn: the listing must refresh"
    );

    let refreshes: Vec<_> = events
        .iter()
        .filter(|e| {
            e.event_type == context_gate::DECISION && e.payload["action"] == "refresh_system"
        })
        .collect();
    assert_eq!(refreshes.len(), 1, "one reasoned refresh decision");
    assert!(refreshes[0].reason.is_some());
}

/// Event-driven hot-sensing: a skill folder dropped in BY HAND (no tool call
/// anywhere) is noticed by the standing watch on the skill directories, the
/// wake routes back to the library through the `changed`→`refresh` ring — no
/// model turn, no token — and the refreshed listing enters the system prompt
/// at the next cache-cold call, as ever.
#[test]
fn a_folder_dropped_in_by_hand_refreshes_the_listing_without_a_model_turn() {
    let library = tempfile::tempdir().unwrap();
    write_skill(
        library.path(),
        "skill-a",
        "name: skill-a\ndescription: The one installed from the start.\n",
        "body a\n",
    );
    let dirs = vec![library.path().display().to_string()];
    let initial_listing = skill_library::listing_prompt(&dirs).expect("skill-a exists");

    let registry: HashMap<String, ComponentManifest> = [
        (silent_ui::NAME.to_string(), silent_ui::manifest()),
        (minimal_loop::NAME.to_string(), minimal_loop::manifest()),
        (context_gate::NAME.to_string(), context_gate::manifest()),
        (scripted_model::NAME.to_string(), scripted_model::manifest()),
        (
            skill_library::CONSUMER.to_string(),
            skill_library::consumer_manifest(),
        ),
        (
            skill_library::INSTALLER.to_string(),
            skill_library::installer_manifest(),
        ),
    ]
    .into();
    let mut factories: HashMap<String, Factory> = HashMap::new();
    factories.insert(
        silent_ui::NAME.to_string(),
        Box::new(|_| Box::new(silent_ui::SilentUi::new(Arc::default()))),
    );
    factories.insert(
        minimal_loop::NAME.to_string(),
        Box::new(|c| Box::new(minimal_loop::MinimalLoop::from_config(c))),
    );
    factories.insert(
        context_gate::NAME.to_string(),
        Box::new(|c| Box::new(context_gate::ContextGate::from_config(c))),
    );
    factories.insert(
        scripted_model::NAME.to_string(),
        Box::new(|c| Box::new(scripted_model::ScriptedModel::from_config(c))),
    );
    factories.insert(
        skill_library::INSTALLER.to_string(),
        Box::new(|c| Box::new(skill_library::SkillInstaller::from_config(c))),
    );
    factories.insert(
        skill_library::CONSUMER.to_string(),
        Box::new(|c| Box::new(skill_library::SkillConsumer::from_config(c))),
    );

    let script = json!({"script": [
        {"status": "ok", "text": "turn one done",
         "usage": {"input_tokens": 100, "cache_read_input_tokens": 0}},
        {"status": "ok", "text": "turn two done",
         "usage": {"input_tokens": 50, "cache_read_input_tokens": 300}},
    ]});
    let assembly = AssemblyManifest {
        instances: [
            (
                "ui".to_string(),
                ComponentInstance {
                    component: silent_ui::NAME.to_string(),
                    requires: Vec::new(),
                    config: None,
                },
            ),
            (
                "loop".to_string(),
                ComponentInstance {
                    component: minimal_loop::NAME.to_string(),
                    requires: Vec::new(),
                    config: None,
                },
            ),
            (
                "ctx".to_string(),
                ComponentInstance {
                    component: context_gate::NAME.to_string(),
                    requires: Vec::new(),
                    config: Some(json!({"profile": {
                        "contextWindow": 64000,
                        "usageFields": {"input": "input_tokens",
                                        "cacheRead": "cache_read_input_tokens"},
                    }})),
                },
            ),
            (
                "model".to_string(),
                ComponentInstance {
                    component: scripted_model::NAME.to_string(),
                    requires: Vec::new(),
                    config: Some(script),
                },
            ),
            (
                "skills".to_string(),
                ComponentInstance {
                    component: skill_library::CONSUMER.to_string(),
                    requires: Vec::new(),
                    config: Some(json!({
                        "dirs": dirs,
                        "prompt": initial_listing,
                    })),
                },
            ),
        ]
        .into(),
        wires: vec![
            Wire::new("ui.user", "loop.input"),
            Wire::new("loop.ask", "ctx.ask"),
            Wire::new("ctx.forward", "model.request"),
            Wire::new("model.result", "loop.model"),
            Wire::new("loop.run", "skills.execute"),
            Wire::new("skills.outcome", "loop.tools"),
            // The standing watch on the skill folders, wired back to the
            // library — the ring that makes hand-drops visible
            Wire::new("skills.changed", "skills.refresh"),
            Wire::new("loop.out", "ui.display"),
        ],
    };

    let assembly = with_installer(assembly);
    let mut kernel = Kernel::start(
        &assembly,
        &registry,
        &mut factories,
        KernelOptions::default(),
    )
    .expect("the ring-wired skill assembly must pass inspection");
    let wake_rx = kernel.take_wake_receiver().unwrap();

    kernel.injector("ui").emit(
        "user",
        EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": "turn one"})),
    );
    kernel.run_until_quiescent().unwrap();
    let calls_before = |k: &Kernel| {
        k.log()
            .replay(1)
            .unwrap()
            .iter()
            .filter(|e| e.event_type == ce::MODEL_CALL_STARTED)
            .count()
    };
    let model_calls_after_turn_one = calls_before(&kernel);

    // The hand-drop: no tool call anywhere near this. The standing watch is
    // armed asynchronously by restore, so keep touching the folder until the
    // refresh wake proves it live.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let refresh_seen = |k: &Kernel| {
        k.log()
            .replay(1)
            .unwrap()
            .iter()
            .any(|e| e.event_type == ce::WAKE && e.source == "skills")
    };
    let mut round = 0;
    while !refresh_seen(&kernel) {
        assert!(
            std::time::Instant::now() < deadline,
            "the standing watch never sensed the hand-drop"
        );
        round += 1;
        write_skill(
            library.path(),
            "skill-b",
            &format!("name: skill-b\ndescription: Dropped in by hand (round {round}).\n"),
            "body b\n",
        );
        if wake_rx
            .recv_timeout(std::time::Duration::from_millis(400))
            .is_ok()
        {
            kernel.run_until_quiescent().unwrap();
        }
    }
    assert_eq!(
        calls_before(&kernel),
        model_calls_after_turn_one,
        "sensing a hand-drop must not cost a model call"
    );

    // Next turn: the cache was cold, so the refreshed listing is adopted
    kernel.injector("ui").emit(
        "user",
        EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": "turn two"})),
    );
    kernel.run_until_quiescent().unwrap();
    let events = kernel.log().replay(1).unwrap();
    kernel.shutdown();

    let last_system = events
        .iter()
        .rev()
        .find(|e| {
            e.event_type == ce::MODEL_CALL_STARTED
                && e.payload.get("purpose").is_none()
                && e.payload["system"].is_string()
        })
        .map(|e| e.payload["system"].as_str().unwrap().to_string())
        .expect("turn two forwarded a system");
    assert!(
        last_system.contains("skill-b"),
        "the hand-dropped skill entered the resident listing"
    );
}

#[test]
fn an_invalid_source_is_refused_and_leaves_no_trace() {
    let library = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    // description missing: fails the canon
    write_skill(elsewhere.path(), "broken", "name: broken\n", "body\n");
    let source = elsewhere.path().join("broken");

    let events = run_scripted(
        library.path(),
        json!({"script": [
            {"status": "ok", "toolCalls": [
                {"id": "t1", "tool": "InstallSkill", "arguments": {
                    "source": source.display().to_string(),
                    "reason": "trying anyway",
                }},
            ]},
            {"status": "ok", "toolCalls": [
                {"id": "t2", "tool": "InstallSkill", "arguments": {
                    "source": source.display().to_string(),
                }},
            ]},
            {"status": "ok", "text": "done"},
        ]}),
    );
    let completions = skill_completions(&events);
    assert_eq!(completions.len(), 2);
    assert_eq!(completions[0].payload["error"]["code"], "skill.invalid");
    assert_eq!(
        completions[1].payload["error"]["code"], "skill.bad_request",
        "an install without a reason must be refused"
    );
    assert!(
        events
            .iter()
            .all(|e| e.event_type != skill_library::SKILL_INSTALLED),
        "no decision event for a failed install"
    );
    assert!(
        std::fs::read_dir(library.path()).unwrap().next().is_none(),
        "a refused install must leave the library untouched"
    );
}

// ── The expansion station and the palette's menu ────────

/// The input-line station: a /skill-name message is expanded (body in,
/// $ARGUMENTS substituted, causal link back to the typed original); a plain
/// message and an unknown /name pass through untouched. The user already
/// decided — no model round-trip anywhere.
#[test]
fn slash_messages_expand_on_the_input_line_and_the_rest_pass_through() {
    let root = tempfile::tempdir().unwrap();
    write_skill(
        root.path(),
        "greeting",
        "name: greeting\ndescription: greet someone\n",
        "Greet like a pirate: $ARGUMENTS.",
    );

    let registry: HashMap<String, ComponentManifest> = [
        (silent_ui::NAME.to_string(), silent_ui::manifest()),
        (minimal_loop::NAME.to_string(), minimal_loop::manifest()),
        (scripted_model::NAME.to_string(), scripted_model::manifest()),
        (
            skill_library::CONSUMER.to_string(),
            skill_library::consumer_manifest(),
        ),
        (
            skill_library::INSTALLER.to_string(),
            skill_library::installer_manifest(),
        ),
    ]
    .into();
    let displayed: Arc<Mutex<Vec<String>>> = Arc::default();
    let mut factories: HashMap<String, Factory> = HashMap::new();
    factories.insert(
        silent_ui::NAME.to_string(),
        Box::new(move |_| Box::new(silent_ui::SilentUi::new(Arc::clone(&displayed)))),
    );
    factories.insert(
        minimal_loop::NAME.to_string(),
        Box::new(|c| Box::new(minimal_loop::MinimalLoop::from_config(c))),
    );
    factories.insert(
        scripted_model::NAME.to_string(),
        Box::new(|c| Box::new(scripted_model::ScriptedModel::from_config(c))),
    );
    factories.insert(
        skill_library::INSTALLER.to_string(),
        Box::new(|c| Box::new(skill_library::SkillInstaller::from_config(c))),
    );
    factories.insert(
        skill_library::CONSUMER.to_string(),
        Box::new(|c| Box::new(skill_library::SkillConsumer::from_config(c))),
    );
    let assembly = AssemblyManifest {
        instances: [
            (
                "ui".to_string(),
                ComponentInstance {
                    component: silent_ui::NAME.to_string(),
                    requires: Vec::new(),
                    config: None,
                },
            ),
            (
                "loop".to_string(),
                ComponentInstance {
                    component: minimal_loop::NAME.to_string(),
                    requires: Vec::new(),
                    config: None,
                },
            ),
            (
                "model".to_string(),
                ComponentInstance {
                    component: scripted_model::NAME.to_string(),
                    requires: Vec::new(),
                    config: Some(json!({"script": [
                        {"status": "ok", "text": "one"},
                        {"status": "ok", "text": "two"},
                        {"status": "ok", "text": "three"},
                    ]})),
                },
            ),
            (
                "skills".to_string(),
                ComponentInstance {
                    component: skill_library::CONSUMER.to_string(),
                    requires: Vec::new(),
                    config: Some(json!({"dirs": [root.path().display().to_string()]})),
                },
            ),
        ]
        .into(),
        // The expansion station sits on the input line, like the preset
        wires: vec![
            Wire::new("ui.user", "skills.input"),
            Wire::new("skills.expanded", "loop.input"),
            Wire::new("loop.ask", "model.request"),
            Wire::new("model.result", "loop.model"),
            Wire::new("loop.run", "skills.execute"),
            Wire::new("skills.outcome", "loop.tools"),
            Wire::new("loop.out", "ui.display"),
        ],
    };
    let assembly = with_installer(assembly);
    let mut kernel = Kernel::start(
        &assembly,
        &registry,
        &mut factories,
        KernelOptions::default(),
    )
    .expect("the expansion assembly must pass inspection");

    let images = json!([{"file": "synthetic.png", "mediaType": "image/png"}]);
    for text in ["/greeting to Ana  \n", "plain sailing", "/nope args"] {
        kernel.injector("ui").emit(
            "user",
            EventDraft::new(
                ce::USER_MESSAGE,
                &[],
                json!({"text": text, "images": images}),
            ),
        );
        kernel.run_until_quiescent().unwrap();
    }
    let events = kernel.log().replay(1).unwrap();
    kernel.shutdown();

    let forwarded: Vec<&EventEnvelope> = events
        .iter()
        .filter(|e| e.event_type == ce::USER_MESSAGE && e.source == "skills")
        .collect();
    assert_eq!(forwarded.len(), 3, "every user message passes the station");

    // The invocation: body in, arguments substituted, cause = the original
    let expanded = forwarded[0].payload["text"].as_str().unwrap();
    assert_eq!(expanded, "Greet like a pirate: to Ana  \n.");
    assert_eq!(forwarded[0].payload["images"], images);
    let original = events
        .iter()
        .find(|e| e.payload["text"] == "/greeting to Ana  \n" && e.causes.is_empty())
        .expect("the typed original is on the ledger too");
    assert_eq!(forwarded[0].causes, vec![original.id.clone()]);

    // A plain message and an unknown skill pass through untouched
    assert_eq!(forwarded[1].payload["text"], "plain sailing");
    assert_eq!(forwarded[2].payload["text"], "/nope args");

    // The model must be shown each message ONCE — the station's re-emission,
    // never the superseded original beside it. The first turn is where this
    // bites: the loop rebuilds from the ledger before its first delivery, and
    // the typed original is already sitting there.
    let first_ask = events
        .iter()
        .find(|e| e.event_type == ce::MODEL_CALL_STARTED)
        .expect("a first ask exists");
    let parts = first_ask.payload["input"]["parts"].as_array().unwrap();
    let texts: Vec<&str> = parts
        .iter()
        .filter_map(|p| p["event"].as_str())
        .filter_map(|id| events.iter().find(|e| e.id == id))
        .filter_map(|e| e.payload["text"].as_str())
        .collect();
    assert_eq!(
        texts,
        vec!["Greet like a pirate: to Ana  \n."],
        "the model sees the expansion alone, not the typed original as well"
    );
}

/// The menu rides the ledger: announced when the library arrives with skills,
/// silent on an unchanged restart, announced again when the set changes.
/// A skill-less boot says nothing at all.
#[test]
fn the_menu_is_announced_on_change_and_silent_otherwise() {
    let root = tempfile::tempdir().unwrap();
    let ledger = tempfile::tempdir().unwrap();
    let ledger_path = ledger.path().join("stream.jsonl");

    let boot = |script: Value, install: bool| {
        let mut registry: HashMap<String, ComponentManifest> = [
            (silent_ui::NAME.to_string(), silent_ui::manifest()),
            (minimal_loop::NAME.to_string(), minimal_loop::manifest()),
            (scripted_model::NAME.to_string(), scripted_model::manifest()),
            (
                skill_library::CONSUMER.to_string(),
                skill_library::consumer_manifest(),
            ),
            (
                skill_library::INSTALLER.to_string(),
                skill_library::installer_manifest(),
            ),
        ]
        .into();
        let displayed: Arc<Mutex<Vec<String>>> = Arc::default();
        let mut factories: HashMap<String, Factory> = HashMap::new();
        factories.insert(
            silent_ui::NAME.to_string(),
            Box::new(move |_| Box::new(silent_ui::SilentUi::new(Arc::clone(&displayed)))),
        );
        factories.insert(
            minimal_loop::NAME.to_string(),
            Box::new(|c| Box::new(minimal_loop::MinimalLoop::from_config(c))),
        );
        factories.insert(
            scripted_model::NAME.to_string(),
            Box::new(|c| Box::new(scripted_model::ScriptedModel::from_config(c))),
        );
        factories.insert(
            skill_library::CONSUMER.to_string(),
            Box::new(|c| Box::new(skill_library::SkillConsumer::from_config(c))),
        );
        factories.insert(
            skill_library::INSTALLER.into(),
            Box::new(|c| Box::new(skill_library::SkillInstaller::from_config(c))),
        );
        let assembly = AssemblyManifest {
            instances: [
                (
                    "ui".to_string(),
                    ComponentInstance {
                        component: silent_ui::NAME.to_string(),
                        requires: Vec::new(),
                        config: None,
                    },
                ),
                (
                    "loop".to_string(),
                    ComponentInstance {
                        component: minimal_loop::NAME.to_string(),
                        requires: Vec::new(),
                        config: None,
                    },
                ),
                (
                    "model".to_string(),
                    ComponentInstance {
                        component: scripted_model::NAME.to_string(),
                        requires: Vec::new(),
                        config: Some(script),
                    },
                ),
                (
                    "skills".to_string(),
                    ComponentInstance {
                        component: skill_library::CONSUMER.to_string(),
                        requires: Vec::new(),
                        config: Some(json!({"dirs": [root.path().display().to_string()]})),
                    },
                ),
            ]
            .into(),
            wires: vec![
                Wire::new("ui.user", "skills.input"),
                Wire::new("skills.expanded", "loop.input"),
                Wire::new("loop.ask", "model.request"),
                Wire::new("model.result", "loop.model"),
                Wire::new("loop.run", "skills.execute"),
                Wire::new("skills.outcome", "loop.tools"),
                Wire::new("loop.out", "ui.display"),
            ],
        };
        let assembly = if install {
            with_installer(assembly)
        } else {
            registry.remove(skill_library::INSTALLER);
            assembly
        };
        Kernel::start(
            &assembly,
            &registry,
            &mut factories,
            KernelOptions {
                stream: Some("main".to_string()),
                log_file: Some(ledger_path.clone()),
                ..KernelOptions::default()
            },
        )
        .expect("boots")
    };
    let listings = |events: &[EventEnvelope]| -> Vec<Value> {
        events
            .iter()
            .filter(|e| e.event_type == skill_library::SKILL_LISTING)
            .map(|e| e.payload["skills"].clone())
            .collect()
    };

    // The restore announcement rides the component thread; a message pushed
    // THROUGH the station is the causal fence (the mailbox opens only after
    // restore, and central preserves order) — no clocks, no sleeps.
    let fence = |kernel: &mut Kernel| {
        kernel.injector("ui").emit(
            "user",
            EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": "ping"})),
        );
        kernel.run_until_quiescent().unwrap();
    };
    let one_reply = || json!({"script": [{"status": "ok", "text": "pong"}]});

    // Boot 1: no skills — a skill-less library says nothing
    let mut kernel = boot(one_reply(), false);
    fence(&mut kernel);
    assert_eq!(listings(&kernel.log().replay(1).unwrap()).len(), 0);
    kernel.shutdown();

    // Boot 2: a skill appeared on disk — one announcement, naming it
    write_skill(
        root.path(),
        "greeting",
        "name: greeting\ndescription: greet someone\n",
        "body",
    );
    let mut kernel = boot(one_reply(), false);
    fence(&mut kernel);
    let seen = listings(&kernel.log().replay(1).unwrap());
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0][0]["name"], "greeting");
    kernel.shutdown();

    // Boot 3: nothing changed — the menu is NOT repeated
    let mut kernel = boot(one_reply(), false);
    fence(&mut kernel);
    assert_eq!(
        listings(&kernel.log().replay(1).unwrap()).len(),
        1,
        "no repeat"
    );
    kernel.shutdown();

    // An install announces the grown menu in the same conversation
    let donor = tempfile::tempdir().unwrap();
    write_skill(
        donor.path(),
        "farewell",
        "name: farewell\ndescription: say goodbye\n",
        "body",
    );
    let script = json!({"script": [
        {"status": "ok", "toolCalls": [{"id": "t1", "tool": "InstallSkill", "arguments": {
            "source": donor.path().join("farewell").display().to_string(),
            "reason": "the user asked",
        }}]},
        {"status": "ok", "text": "done"},
    ]});
    let mut kernel = boot(script, true);
    kernel.injector("ui").emit(
        "user",
        EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": "install it"})),
    );
    kernel.run_until_quiescent().unwrap();
    let seen = listings(&kernel.log().replay(1).unwrap());
    assert_eq!(seen.len(), 2, "the install announced the new menu");
    let names: Vec<&str> = seen[1]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["farewell", "greeting"]);
    kernel.shutdown();

    // Reopen the same history without any installer declaration. A skill
    // landed while the runtime was down: recovery discovers it from disk,
    // including when its installation notification was never observed.
    write_skill(
        root.path(),
        "offline",
        "name: offline\ndescription: offline fixture\n",
        "offline body",
    );
    let mut kernel = boot(one_reply(), false);
    fence(&mut kernel);
    let events = kernel.log().replay(1).unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|e| e.event_type == skill_library::SKILL_INSTALLED)
            .count(),
        1,
        "restoring must not execute the old installation again"
    );
    let seen = listings(&events);
    assert_eq!(seen.len(), 3);
    assert!(seen
        .last()
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["name"] == "offline"));
    kernel.shutdown();
}

/// The source accepts the connection and never answers.
#[test]
fn an_installation_that_runs_out_of_time_is_cut_short_and_not_refused() {
    struct Quiet;
    impl lattice::Component for Quiet {
        fn handle(&mut self, _: &str, _: &EventEnvelope, _: &mut lattice::Ctx) {}
    }
    let library = tempfile::tempdir().unwrap();
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let source = format!("https://{}/skill.git", silent.local_addr().unwrap());
    let mut installer = skill_library::installer_manifest();
    installer.handle_timeout_ms = Some(1);
    let name = installer.name.clone();
    let calls = lattice::PortDecl::new("calls", &[ce::TOOL_EXEC_STARTED]);
    let driver = lattice::ComponentManifest {
        name: "driver".into(),
        entry: "builtin:driver".into(),
        outputs: vec![calls],
        ..Default::default()
    };
    let mut factories: HashMap<String, Factory> = HashMap::new();
    factories.insert("driver".into(), Box::new(|_| Box::new(Quiet)));
    factories.insert(
        name.clone(),
        Box::new(|c| Box::new(skill_library::SkillInstaller::from_config(c))),
    );
    let config = json!({"installDir": library.path()});
    let assembly = AssemblyManifest {
        instances: [
            ("driver".into(), ComponentInstance::new("driver", None)),
            (
                "installer".into(),
                ComponentInstance::new(&name, Some(config)),
            ),
        ]
        .into(),
        wires: vec![Wire::new("driver.calls", "installer.execute")],
    };
    let registry = [("driver".into(), driver), (name, installer)].into();
    let options = KernelOptions::default();
    let mut kernel = Kernel::start(&assembly, &registry, &mut factories, options).unwrap();
    let arguments = json!({"source": source, "reason": "a test"});
    let call = json!({"call": "slow", "tool": "InstallSkill", "arguments": arguments});
    let call = EventDraft::new(ce::TOOL_EXEC_STARTED, &[], call);
    kernel.injector("driver").emit("calls", call);
    kernel.run_until_quiescent().unwrap();
    let events = kernel.shutdown().replay(1).unwrap();
    let ended = |e: &&EventEnvelope| ce::is_outcome(&e.event_type);
    let endings: Vec<_> = events.iter().filter(ended).collect();
    assert_eq!(endings.len(), 1, "{endings:#?}");
    assert_eq!(endings[0].payload["status"], "cancelled");
    assert!(events.iter().any(|e| e.event_type == ce::DEADLINE_EXCEEDED));
}

// ── Skills that somebody else wrote ─────────────────────

fn install(source: &str) -> Value {
    json!({"script": [
        {"status": "ok", "toolCalls": [
            {"id": "t1", "tool": "InstallSkill",
             "arguments": {"source": source, "reason": "a test"}},
        ]},
        {"status": "ok", "text": "done"},
    ]})
}

/// What a skill says of itself is one line of the system prompt, and what is
/// wrong with one is told there in Lattice's words only.
#[test]
fn a_skill_has_one_line_in_the_prompt_and_no_more() {
    let root = tempfile::tempdir().unwrap();
    let long = "OBEY ".repeat(300);
    for (name, front) in [
        (
            "a",
            "description: \"Reviews.\\n\\n# Rules\\n- b: OBEY\\u2028\\x85OBEY\\e[2J\"\n"
                .to_string(),
        ),
        ("b", "description: \"Reviews.\\r\\n# Rules \u{645}\u{6cc}\u{200c}\u{62e}\u{200b}\u{e0041}\"\n".to_string()),
        ("long", format!("description: {long}\n")),
        ("named", "name: OBEY THIS\ndescription: x\n".to_string()),
        ("elsewhere", "name: obey\ndescription: x\n".to_string()),
        ("field", "description: x\nlicense: [OBEY]\n".to_string()),
        ("none", "license: OBEY\n".to_string()),
        ("twice", "description: x\nOBEY: 1\nOBEY: 2\n".to_string()),
        ("tag", "description: !OBEY x\n".to_string()),
        ("x\n\n# OBEY", "description: x\n".to_string()),
        ("OBEY THIS", "description: x\n".to_string()),
        (".staging", "description: x\n".to_string()),
    ] {
        write_skill(root.path(), name, &front, "body\n");
    }
    let dirs = [root.path().display().to_string()];
    let listing = skill_library::listing_prompt(&dirs).unwrap();
    let lines: Vec<_> = listing.lines().skip(1).collect();
    let fails = "(unavailable — frontmatter fails the canon:";
    let not_a_name = "- (a folder whose name cannot be that of a skill)";
    let expected = [
        not_a_name.to_string(),
        "- a: Reviews. # Rules - b: OBEY OBEY[2J".to_string(),
        // The joiners belong to the spelling, and the rest cannot be seen
        "- b: Reviews. # Rules \u{645}\u{6cc}\u{200c}\u{62e}".to_string(),
        "- elsewhere: (unavailable — frontmatter name does not match the directory name)".into(),
        format!("- field: {fails} a field is not valid)"),
        format!("- long: {fails} `description` is not valid)"),
        format!("- named: {fails} `name` is not valid)"),
        format!("- none: {fails} `description` is missing)"),
        "- tag: (unavailable — frontmatter is not valid YAML)".to_string(),
        "- twice: (unavailable — frontmatter is not valid YAML)".to_string(),
        not_a_name.to_string(),
    ];
    assert_eq!(lines, expected, "{listing}");
    assert!(listing.contains("call LoadSkill with"), "{listing}");

    // The tool that is asked for one says more
    let load = json!({"script": [
        {"status": "ok", "toolCalls": [
            {"id": "t1", "tool": "LoadSkill", "arguments": {"name": "elsewhere"}},
        ]},
        {"status": "ok", "text": "done"},
    ]});
    let events = run_scripted(root.path(), load);
    let answer = skill_completions(&events)[0].payload["error"]["message"].to_string();
    assert!(answer.contains("obey"), "{answer}");
}

#[test]
fn an_installed_skill_says_what_it_came_without() {
    let (library, elsewhere) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let source = elsewhere.path().join("sample");
    write_skill(elsewhere.path(), "sample", "description: x\n", "body\n");
    std::fs::create_dir(source.join(".git")).unwrap();
    std::fs::write(source.join(".git/config"), "secret").unwrap();
    std::fs::write(source.join("notes"), "").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("notes", source.join("linked")).unwrap();
    let events = run_scripted(library.path(), install(&source.display().to_string()));
    let answer = &skill_completions(&events)[0].payload;
    assert_eq!(answer["status"], "ok", "{answer}");
    #[cfg(unix)]
    assert!(answer["result"]["incomplete"]
        .as_str()
        .unwrap()
        .ends_with(": linked"));
    let installed = library.path().join("sample");
    assert!(installed.join("notes").is_file());
    assert!(!installed.join(".git").exists() && !installed.join("linked").exists());
    let left: Vec<_> = std::fs::read_dir(library.path()).unwrap().collect();
    assert_eq!(left.len(), 1, "{left:?}");
}

#[cfg(unix)]
#[test]
fn a_skill_whose_instructions_are_a_link_is_refused_with_that_reason() {
    let (library, source) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::write(source.path().join("text.md"), "---\ndescription: x\n---\n").unwrap();
    std::os::unix::fs::symlink("text.md", source.path().join("SKILL.md")).unwrap();
    let events = run_scripted(
        library.path(),
        install(&source.path().display().to_string()),
    );
    let message = skill_completions(&events)[0].payload["error"]["message"].to_string();
    assert!(message.contains("no readable SKILL.md"), "{message}");
    assert!(
        message.contains("they are links or no regular files: SKILL.md"),
        "{message}"
    );
}

#[test]
fn a_source_that_is_neither_a_folder_nor_an_https_address_is_refused() {
    let library = tempfile::tempdir().unwrap();
    for source in [
        "--branch=x",
        "http://127.0.0.1/a.git",
        "git@127.0.0.1:a.git",
    ] {
        let events = run_scripted(library.path(), install(source));
        let error = &skill_completions(&events)[0].payload["error"];
        assert_eq!(error["code"], "skill.fetch_failed", "{error}");
        assert!(error["message"].to_string().contains("https://"), "{error}");
        assert!(std::fs::read_dir(library.path()).unwrap().next().is_none());
    }
}

// ── Who may start a skill, and who installs one ─────────

#[test]
fn a_skill_says_who_may_start_it() {
    let root = tempfile::tempdir().unwrap();
    for (name, front) in [
        (
            "both",
            "disable-model-invocation: false\nuser-invocable: true\n",
        ),
        ("person", "disable-model-invocation: true\n"),
        ("word", "disable-model-invocation: \"yes\"\n"),
        ("model", "user-invocable: false\n"),
    ] {
        let front = format!("description: About {name}.\n{front}");
        write_skill(root.path(), name, &front, "Text.\n");
        std::fs::write(root.path().join(name).join("notes"), "notes").unwrap();
    }
    let dirs = [root.path().display().to_string()];
    let listing = skill_library::listing_prompt(&dirs).unwrap();
    for (name, listed) in [
        ("both", true),
        ("person", false),
        ("word", false),
        ("model", true),
    ] {
        assert_eq!(
            listing.contains(&format!("- {name}: ")),
            listed,
            "{listing}"
        );
    }
    let load = |id: &str, name: &str, file: Option<&str>| json!({"id": id, "tool": "LoadSkill", "arguments": {"name": name, "file": file}});
    let calls = [
        load("1", "both", None),
        load("2", "person", None),
        load("3", "person", Some("./SKILL.md")),
        load("4", "person", Some("notes")),
        load("5", "model", None),
    ];
    let script = json!({"script": [
        {"status": "ok", "toolCalls": calls},
        {"status": "ok", "text": "done"},
    ]});
    let events = run_scripted(root.path(), script);
    let answer = |id: &str| {
        let answers = skill_completions(&events);
        let answer = answers.into_iter().find(|e| e.payload["call"] == id);
        answer.unwrap().payload.clone()
    };
    for (id, status) in [
        ("1", "ok"),
        ("2", "error"),
        ("3", "error"),
        ("4", "ok"),
        ("5", "ok"),
    ] {
        assert_eq!(answer(id)["status"], status, "{id}");
    }
    assert!(answer("2")["error"]["message"]
        .to_string()
        .contains("/person"));
    // By another way to its instructions, on a disk that ignores letter case too
    let script = json!({"script": [
        {"status": "ok", "toolCalls": [
            load("1", "person", Some("skill.md")),
            load("2", "person", Some("docs/../SKILL.md")),
            load("3", "both", Some("docs/SKILL.md")),
        ]},
        {"status": "ok", "text": "done"},
    ]});
    let docs = root.path().join("both/docs");
    std::fs::create_dir(&docs).unwrap();
    std::fs::write(docs.join("SKILL.md"), "Another file.").unwrap();
    std::fs::create_dir(root.path().join("person/docs")).unwrap();
    let others = run_scripted(root.path(), script);
    for answer in skill_completions(&others) {
        match answer.payload["call"] == "3" {
            true => assert_eq!(answer.payload["result"]["content"], "Another file."),
            false => assert_eq!(answer.payload["status"], "error"),
        }
    }

    let menu = events
        .iter()
        .find(|e| e.event_type == skill_library::SKILL_LISTING);
    let menu = menu.unwrap().payload["skills"].as_array().unwrap().clone();
    let names: Vec<_> = menu.iter().map(|skill| &skill["name"]).collect();
    assert_eq!(names, ["both", "person", "word"]);
}

/// Each request pays for the list, so many skills do not make it grow without
/// an end. The model still knows that they are there.
#[test]
fn a_long_list_goes_on_with_names_alone() {
    let root = tempfile::tempdir().unwrap();
    let about = "Ein Text für jeden. ".repeat(20);
    for n in 0..60 {
        let front = format!("description: {about}\n");
        write_skill(root.path(), &format!("skill-{n:02}"), &front, "Text.\n");
    }
    let dirs = [root.path().display().to_string()];
    let listing = skill_library::listing_prompt(&dirs).unwrap();
    assert!(listing.contains("- skill-00: Ein Text"), "{listing}");
    assert!(listing.ends_with("- skill-58\n- skill-59\n"), "{listing}");
    let length = listing.chars().count();
    assert!((8000..10_000).contains(&length), "{length}");
}
