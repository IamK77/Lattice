//! install_component_from: the agent-facing "install a ready-made component
//! from a source" path. A local package (component.json + the files its
//! entry runs) is fetched, held to the component canon, exam-graded, wired
//! like its peers, hot-installed and persisted through the overlay. A
//! rejected source leaves no trace.
#![cfg(unix)]

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use lattice::components::{minimal_loop, scripted_model, silent_ui, workshop_sink};
use lattice::core_events as ce;
use lattice::workshop::{fetch_and_install, pending_fetch_installs, BuildOutcome};
use lattice::{
    overlay, AssemblyManifest, ComponentInstance, ComponentManifest, EventDraft, Factory, Kernel,
    KernelOptions, Wire,
};

const GREETER_PY: &str = r#"#!/usr/bin/env python3
import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    if "hello" in msg:
        continue
    if "stop" in msg:
        break
    if "deliver" not in msg:
        continue
    event = msg["deliver"]["event"]
    p = event["payload"]
    if p.get("tool") == "greet":
        name = (p.get("arguments") or {}).get("name", "?")
        out = {"call": p.get("call"), "status": "ok", "result": f"hello {name}"}
    else:
        out = {"call": p.get("call"), "status": "error", "error": {
            "code": "tool.unknown", "message": "unknown tool", "blame": "request"}}
    print(json.dumps({"emit": {"port": "outcome", "type": "core.tool.exec_completed",
                               "causes": [event["id"]], "payload": out}}), flush=True)
    print(json.dumps({"processed": True}), flush=True)
"#;

fn write_package(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("greeter.py"), GREETER_PY).unwrap();
    std::fs::write(
        dir.join("component.json"),
        serde_json::to_string_pretty(&json!({
            "name": "greeter",
            "version": "0.1.0",
            "runtime": "process",
            "entry": "python3 {dir}/greeter.py",
            "inputs": [{"name": "execute", "events": ["core.tool.exec_started"]}],
            "outputs": [{"name": "outcome", "events": ["core.tool.exec_completed"]}],
            "implements": ["tool-provider"],
            "tools": [{
                "name": "greet",
                "description": "greet someone",
                "parameters": {"type": "object",
                               "properties": {"name": {"type": "string"}},
                               "required": ["name"]},
                "effects": {"reversible": true},
            }],
        }))
        .unwrap(),
    )
    .unwrap();
}

fn start(script: Value, displayed: Arc<Mutex<Vec<String>>>) -> Kernel {
    start_with(script, displayed, KernelOptions::default())
}

fn start_with(script: Value, displayed: Arc<Mutex<Vec<String>>>, options: KernelOptions) -> Kernel {
    let sink: Factory = Box::new(|_| Box::new(workshop_sink::WorkshopSink));
    start_with_sink(script, displayed, options, sink)
}

fn start_with_sink(
    script: Value,
    displayed: Arc<Mutex<Vec<String>>>,
    options: KernelOptions,
    sink: Factory,
) -> Kernel {
    let registry: HashMap<String, ComponentManifest> = [
        (silent_ui::NAME.to_string(), silent_ui::manifest()),
        (minimal_loop::NAME.to_string(), minimal_loop::manifest()),
        (scripted_model::NAME.to_string(), scripted_model::manifest()),
        (workshop_sink::NAME.to_string(), workshop_sink::manifest()),
    ]
    .into();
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
    factories.insert(workshop_sink::NAME.to_string(), sink);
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
                "workshop".to_string(),
                ComponentInstance {
                    component: workshop_sink::NAME.to_string(),
                    requires: Vec::new(),
                    config: None,
                },
            ),
        ]
        .into(),
        wires: vec![
            Wire::new("ui.user", "loop.input"),
            Wire::new("loop.ask", "model.request"),
            Wire::new("model.result", "loop.model"),
            Wire::new("loop.run", "workshop.execute"),
            Wire::new("workshop.outcome", "loop.tools"),
            Wire::new("loop.out", "ui.display"),
        ],
    };
    Kernel::start(&assembly, &registry, &mut factories, options).unwrap()
}

/// The host loop: run to quiescence, service fetch-installs, run again —
/// what the chat example does.
fn drive_to_completion(
    kernel: &mut Kernel,
    components_dir: &Path,
    overlay_path: Option<&Path>,
) -> Vec<String> {
    let mut outcomes = Vec::new();
    loop {
        kernel.run_until_quiescent().unwrap();
        let pending = pending_fetch_installs(kernel).unwrap();
        if pending.is_empty() {
            break;
        }
        for req in pending {
            let outcome = fetch_and_install(
                kernel,
                &req,
                components_dir,
                "loop",
                overlay_path,
                |_, _| true,
            )
            .unwrap();
            let payload = match outcome {
                BuildOutcome::Installed(msg) => {
                    outcomes.push(format!("installed: {msg}"));
                    json!({"call": req.call, "status": "ok", "result": msg})
                }
                BuildOutcome::Rejected(why) => {
                    outcomes.push(format!("rejected: {why}"));
                    json!({"call": req.call, "status": "error",
                           "error": {"code": "workshop.rejected", "message": why,
                                     "blame": "request"}})
                }
            };
            kernel.injector("workshop").emit(
                "outcome",
                EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[&req.cause], payload),
            );
        }
    }
    outcomes
}

#[test]
fn a_packaged_component_installs_serves_and_persists() {
    let package = tempfile::tempdir().unwrap();
    let source = package.path().join("greeter");
    write_package(&source);
    // None of these is part of the component, and the pipe has no writer
    std::fs::create_dir(source.join(".git")).unwrap();
    std::fs::write(source.join(".git/config"), "secret").unwrap();
    std::os::unix::fs::symlink("greeter.py", source.join("linked")).unwrap();
    let mut pipe = std::process::Command::new("mkfifo");
    assert!(pipe.arg(source.join("pipe")).status().unwrap().success());
    let home = tempfile::tempdir().unwrap();
    let components_dir = home.path().join("components");
    let overlay_path = home.path().join("assembly.json");

    let displayed: Arc<Mutex<Vec<String>>> = Arc::default();
    let script = json!({"script": [
        {"status": "ok", "toolCalls": [
            {"id": "t1", "tool": "InstallComponentFrom", "arguments": {
                "source": package.path().join("greeter").display().to_string(),
                "reason": "the user wants greetings",
            }}]},
        {"status": "ok", "toolCalls": [
            {"id": "t2", "tool": "greet", "arguments": {"name": "lattice"}}]},
        {"status": "ok", "text": "done"},
    ]});
    let mut kernel = start(script, Arc::clone(&displayed));
    kernel.injector("ui").emit(
        "user",
        EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": "install and greet"})),
    );
    let outcomes = drive_to_completion(&mut kernel, &components_dir, Some(&overlay_path));
    assert_eq!(outcomes.len(), 1);
    assert!(outcomes[0].starts_with("installed:"), "{outcomes:?}");

    // The fetched component answered its tool in the same conversation
    let greeted = kernel.log().replay(1).unwrap().into_iter().any(|e| {
        e.event_type == ce::TOOL_EXEC_COMPLETED
            && e.source == "greeter"
            && e.payload["result"] == "hello lattice"
    });
    assert!(greeted, "the installed component served its tool");
    kernel.shutdown();

    // Landed under its own roof, entry resolved, and persisted: a fresh
    // baseline plus the overlay brings it back
    assert!(components_dir.join("greeter/greeter.py").is_file());
    let names = |folder: &Path| {
        let entries = std::fs::read_dir(folder).unwrap();
        let mut names: Vec<_> = entries.map(|entry| entry.unwrap().file_name()).collect();
        names.sort();
        names
    };
    assert_eq!(names(&components_dir), ["greeter"]);
    let installed = names(&components_dir.join("greeter"));
    assert_eq!(installed, ["component.json", "greeter.py"]);
    let left_out = outcomes[0].split_once("no regular files: ").unwrap().1;
    assert!(left_out.contains("linked") && left_out.contains("pipe"));
    let mut registry: HashMap<String, ComponentManifest> = HashMap::new();
    let mut assembly = AssemblyManifest::default();
    let report = overlay::apply(&mut registry, &mut assembly, &overlay_path).unwrap();
    assert_eq!(report.instances, 1);
    let entry = &registry["greeter"].entry;
    assert!(
        entry.contains(components_dir.to_str().unwrap()),
        "the {{dir}} placeholder resolved to the installed location: {entry}"
    );
}

/// The PRODUCT path, not the example's. `Workshop::run` is what both hosts
/// call at their quiet point, so this drives it directly: the agent asks to
/// install, the host services it inside the same run, and the newcomer answers
/// its own tool in the same conversation — with no host loop written by hand.
#[test]
fn the_hosts_own_service_installs_and_the_newcomer_serves_in_the_same_run() {
    let package = tempfile::tempdir().unwrap();
    write_package(&package.path().join("greeter"));
    let home = tempfile::tempdir().unwrap();

    let displayed: Arc<Mutex<Vec<String>>> = Arc::default();
    let script = json!({"script": [
        {"status": "ok", "toolCalls": [
            {"id": "t1", "tool": "InstallComponentFrom", "arguments": {
                "source": package.path().join("greeter").display().to_string(),
                "reason": "the user wants greetings",
            }}]},
        {"status": "ok", "toolCalls": [
            {"id": "t2", "tool": "greet", "arguments": {"name": "lattice"}}]},
        {"status": "ok", "text": "done"},
    ]});
    let mut kernel = start(script, Arc::clone(&displayed));
    kernel.injector("ui").emit(
        "user",
        EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": "install and greet"})),
    );

    let shop = lattice::workshop::Workshop {
        workshop_dir: home.path().join("workshop"),
        components_dir: home.path().join("components"),
        loop_instance: "loop".to_string(),
        overlay: Some(home.path().join("assembly.json")),
    };
    shop.run(&mut kernel)
        .expect("the serviced run must not fail");

    let events = kernel.log().replay(1).unwrap();
    kernel.shutdown();

    let installed = events.iter().any(|e| {
        e.event_type == ce::TOOL_EXEC_COMPLETED
            && e.payload["call"] == "t1"
            && e.payload["status"] == "ok"
    });
    assert!(installed, "the host answered the install request itself");
    let greeted = events.iter().any(|e| {
        e.event_type == ce::TOOL_EXEC_COMPLETED
            && e.source == "greeter"
            && e.payload["result"] == "hello lattice"
    });
    assert!(
        greeted,
        "the newcomer served its tool inside the SAME run — the agent never had \
         to be prompted again"
    );
    assert!(home.path().join("components/greeter/greeter.py").is_file());
}

#[test]
fn a_source_without_a_manifest_is_rejected_and_leaves_no_trace() {
    let package = tempfile::tempdir().unwrap();
    std::fs::write(package.path().join("whatever.txt"), "not a component").unwrap();
    std::os::unix::fs::symlink("whatever.txt", package.path().join("component.json")).unwrap();
    let outcome = rejected(package.path());
    assert!(outcome.contains("no readable component.json"), "{outcome}");
    assert!(
        outcome.contains("no regular files: component.json"),
        "{outcome}"
    );
}

#[test]
fn a_component_that_breaks_the_protocol_is_rejected_whatever_its_role() {
    let package = tempfile::tempdir().unwrap();
    let broken = |change: &dyn Fn(&mut Value), script: &str| {
        write_package(package.path());
        std::fs::write(package.path().join("greeter.py"), script).unwrap();
        let path = package.path().join("component.json");
        let mut manifest = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        change(&mut manifest);
        std::fs::write(&path, manifest.to_string()).unwrap();
        rejected(package.path())
    };
    let outcome = broken(&|manifest| manifest["bridge"] = json!(2), GREETER_PY);
    assert!(outcome.contains("speaks bridge protocol v2"), "{outcome}");

    // Valid for the schema, and still no number that Rust reads as one.
    let outcome = broken(&|manifest| manifest["bridge"] = json!(1.0), GREETER_PY);
    assert!(outcome.contains("cannot be read"), "{outcome}");

    // It claims no role, so no other exam would have noticed.
    let fragile = GREETER_PY.replace("if \"deliver\" not in msg:", "if False:");
    assert_ne!(fragile, GREETER_PY);
    let outcome = broken(&|manifest| manifest["implements"] = json!([]), &fragile);
    assert!(outcome.contains("bridge protocol exam failed"), "{outcome}");

    // The exam keeps from it what the kernel would. It cannot answer if so.
    let curious = GREETER_PY.replace(
        "for line in sys.stdin:",
        "import os\nif 'PATH' not in os.environ: sys.exit()\nfor line in sys.stdin:",
    );
    let outcome = broken(&|manifest| manifest["implements"] = json!([]), &curious);
    assert!(outcome.contains("closed its output"), "{outcome}");
}

/// The name becomes that of a folder, and nothing else.
#[test]
fn a_component_whose_name_is_a_path_is_rejected() {
    let base = tempfile::tempdir().unwrap();
    let package = base.path().join("package");
    write_package(&package);
    let outside = base.path().join("outside");
    let path = package.join("component.json");
    let mut manifest: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let absolute = outside.display().to_string();
    for name in [
        "../outside",
        &absolute,
        "..",
        ".",
        "",
        ".hidden",
        "a/b",
        "a\nb",
    ] {
        manifest["name"] = json!(name);
        std::fs::write(&path, manifest.to_string()).unwrap();
        let outcome = rejected(&package);
        assert!(
            outcome.contains("cannot be the name of a folder"),
            "{outcome}"
        );
        assert!(!outside.exists(), "{name:?}");
    }
}

#[test]
fn a_component_from_an_odd_source_is_rejected() {
    for source in [
        "--branch=x",
        "http://127.0.0.1/a.git",
        "git@127.0.0.1:a.git",
    ] {
        let outcome = rejected(Path::new(source));
        assert!(outcome.contains("https://"), "{outcome}");
    }
}

/// Try to install what is in `package`, and say why it was refused.
fn rejected(package: &Path) -> String {
    let home = tempfile::tempdir().unwrap();
    let components_dir = home.path().join("components");

    let displayed: Arc<Mutex<Vec<String>>> = Arc::default();
    let script = json!({"script": [
        {"status": "ok", "toolCalls": [
            {"id": "t1", "tool": "InstallComponentFrom", "arguments": {
                "source": package.display().to_string(),
                "reason": "trying anyway",
            }}]},
        {"status": "ok", "text": "done"},
    ]});
    let options = KernelOptions {
        child_env_deny: vec!["PATH".into()],
        ..Default::default()
    };
    let mut kernel = start_with(script, Arc::clone(&displayed), options);
    kernel.injector("ui").emit(
        "user",
        EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": "install it"})),
    );
    let outcomes = drive_to_completion(&mut kernel, &components_dir, None);
    kernel.shutdown();

    assert_eq!(outcomes.len(), 1);
    assert!(outcomes[0].starts_with("rejected:"), "{outcomes:?}");
    let residue: Vec<_> = std::fs::read_dir(&components_dir)
        .map(|d| d.filter_map(|e| e.ok()).collect())
        .unwrap_or_default();
    assert!(
        residue.is_empty(),
        "a rejected source must leave nothing behind: {residue:?}"
    );
    outcomes[0].clone()
}

/// Stands for a variable that holds a model key. Its value is no key.
const FAKE_KEY: &str = "LATTICE_TEST_FAKE_KEY";

/// Installing runs new code several times before it is part of the assembly, and
/// once more after that. It must never see what the kernel withholds.
#[test]
fn new_code_never_sees_a_withheld_variable() {
    // Set only in a process of its own: other tests run at the same time.
    if std::env::var(FAKE_KEY).is_err() {
        let again = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "new_code_never_sees_a_withheld_variable"])
            .env(FAKE_KEY, "not-a-key")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&again.stdout);
        assert!(again.status.success(), "{said}");
        assert!(said.contains("1 passed"), "{said}");
        return;
    }

    let home = tempfile::tempdir().unwrap();
    let record = home.path().join("starts");
    let spy = |name: &str, script: &str| {
        format!(
            "import os\nwith open({record:?}, 'a') as record:\n    \
             record.write('{name} ' + ('saw it' if '{FAKE_KEY}' in os.environ else 'clean') + '\\n')\n\
             {script}"
        )
    };
    // Keeps to the protocol and says nothing.
    let quiet =
        "import json, sys\nfor line in sys.stdin:\n    if 'deliver' in json.loads(line):\n        \
                 print('{\"processed\": true}', flush=True)\n";
    let package = |name: &str, script: &str, change: &dyn Fn(&mut Value)| {
        let at = home.path().join(name);
        write_package(&at);
        std::fs::write(at.join("greeter.py"), spy(name, script)).unwrap();
        let path = at.join("component.json");
        let mut manifest: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        manifest["name"] = json!(name);
        change(&mut manifest);
        std::fs::write(&path, manifest.to_string()).unwrap();
        json!({"tool": "InstallComponentFrom", "arguments": {
            "source": at.display().to_string(), "reason": "to see what it sees"}})
    };
    let tool = package("tool", GREETER_PY, &|_| {});
    let frontend = package("frontend", quiet, &|manifest| {
        let profiles = lattice::core_profiles();
        let profile = profiles
            .into_iter()
            .find(|profile| profile.name == "frontend");
        let profile = profile.unwrap();
        manifest["inputs"] = json!(profile.inputs);
        manifest["outputs"] = json!(profile.outputs);
        manifest["implements"] = json!(["frontend"]);
        manifest["tools"] = json!([]);
    });
    let roleless = package("roleless", quiet, &|manifest| {
        manifest["implements"] = json!([]);
        manifest["tools"] = json!([]);
    });
    let built = json!({"tool": "InstallComponent", "arguments": {
        "instance": "built", "tool_name": "greet_too", "tool_description": "greet someone",
        "tool_parameters": {"type": "object"}, "reason": "to see what it sees",
        "source": spy("built", &GREETER_PY.replace("greet", "greet_too")),
    }});
    let mut turns: Vec<Value> = Vec::new();
    for (at, call) in [tool, frontend, roleless, built].into_iter().enumerate() {
        let mut call = call;
        call["id"] = json!(format!("t{at}"));
        turns.push(json!({"status": "ok", "toolCalls": [call]}));
    }
    turns.push(json!({"status": "ok", "text": "done"}));
    let options = KernelOptions {
        child_env_deny: vec![FAKE_KEY.into()],
        ..Default::default()
    };
    let mut kernel = start_with(json!({ "script": turns }), Arc::default(), options);
    let ask = EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": "install them"}));
    kernel.injector("ui").emit("user", ask);
    let shop = lattice::workshop::Workshop {
        workshop_dir: home.path().join("workshop"),
        components_dir: home.path().join("components"),
        loop_instance: "loop".to_string(),
        overlay: None,
    };
    shop.run(&mut kernel).unwrap();
    // The last ones may still be starting, and stopping them would be quicker.
    let expected = [("tool", 3), ("frontend", 3), ("roleless", 2), ("built", 3)];
    let total: usize = expected.iter().map(|(_, times)| times).sum();
    let read = || std::fs::read_to_string(&record).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while read().lines().count() < total && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let events = kernel.log().replay(1).unwrap();
    kernel.shutdown();
    let answers = events
        .iter()
        .filter(|e| e.event_type == ce::TOOL_EXEC_COMPLETED);
    let answers: Vec<&Value> = answers.map(|e| &e.payload).collect();
    assert_eq!(answers.len(), 4);
    assert!(
        answers.iter().all(|answer| answer["status"] == "ok"),
        "{answers:?}"
    );

    let starts = read();
    assert!(!starts.contains("saw it"), "{starts}");
    // Every exam, and then the component itself.
    for (name, times) in expected {
        let started = starts
            .lines()
            .filter(|line| *line == format!("{name} clean"));
        assert_eq!(started.count(), times, "{name}: {starts}");
    }
}

// ── The gated path: install through a trust gate (the standard preset shape) ──

use lattice::components::trust_policy;

/// A gated assembly, exactly the preset's workshop line: the install request
/// passes the trust gate (stance ask) before reaching the workshop, and a
/// human proxy answers the authorization card. This is the shape that used to
/// loop: the service loop saw the request while it was still at the gate,
/// serviced it, and its completion was rejected (the workshop never witnessed
/// the pre-gate start), so the install never cleared and re-downloaded forever.
fn start_gated(script: Value, grants: &Path) -> Kernel {
    start_gated_at(script, grants, None)
}

/// The same, on a named ledger so a second start REOPENS the first one's
/// history — which is when the question "has this request been dealt with?"
/// gets its hardest test.
fn start_gated_at(script: Value, grants: &Path, log: Option<&Path>) -> Kernel {
    let registry: HashMap<String, ComponentManifest> = [
        (silent_ui::NAME.to_string(), silent_ui::manifest()),
        (minimal_loop::NAME.to_string(), minimal_loop::manifest()),
        (scripted_model::NAME.to_string(), scripted_model::manifest()),
        (trust_policy::NAME.to_string(), trust_policy::manifest()),
        (workshop_sink::NAME.to_string(), workshop_sink::manifest()),
    ]
    .into();
    let mut factories: HashMap<String, Factory> = HashMap::new();
    factories.insert(
        silent_ui::NAME.to_string(),
        Box::new(|_| Box::new(silent_ui::SilentUi::new(Arc::new(Mutex::new(Vec::new()))))),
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
        trust_policy::NAME.to_string(),
        Box::new(|c| Box::new(trust_policy::TrustPolicy::from_config(c))),
    );
    factories.insert(
        workshop_sink::NAME.to_string(),
        Box::new(|_| Box::new(workshop_sink::WorkshopSink)),
    );
    let inst = |c: &str, cfg: Option<Value>| ComponentInstance {
        component: c.to_string(),
        config: cfg,
        requires: Vec::new(),
    };
    let assembly = AssemblyManifest {
        instances: [
            ("ui".to_string(), inst(silent_ui::NAME, None)),
            ("loop".to_string(), inst(minimal_loop::NAME, None)),
            (
                "model".to_string(),
                inst(scripted_model::NAME, Some(script)),
            ),
            (
                "trust".to_string(),
                inst(
                    trust_policy::NAME,
                    Some(json!({"stance": "ask", "grants": grants.display().to_string()})),
                ),
            ),
            ("workshop".to_string(), inst(workshop_sink::NAME, None)),
        ]
        .into(),
        wires: vec![
            Wire::new("ui.user", "loop.input"),
            Wire::new("loop.ask", "model.request"),
            Wire::new("model.result", "loop.model"),
            Wire::new("loop.run", "trust.review"),
            Wire::new("trust.verdict", "loop.tools"),
            Wire::new("ui.answer", "trust.answer"),
            Wire::new("trust.forward", "workshop.execute"),
            Wire::new("workshop.outcome", "loop.tools"),
            Wire::new("loop.out", "ui.display"),
        ],
    };
    let mut f = factories;
    let options = KernelOptions {
        stream: log.map(|_| "st_gated".to_string()),
        log_file: log.map(Path::to_path_buf),
        ..KernelOptions::default()
    };
    Kernel::start(&assembly, &registry, &mut f, options).unwrap()
}

/// The one authorization request currently unanswered, if any. A decision
/// names the REVIEWED call (its cause), not the request event, so correlate
/// the request's reviewed-call id against the decisions' causes.
fn open_auth(kernel: &Kernel) -> Option<String> {
    let events = kernel.log().replay(1).unwrap();
    let decided: std::collections::HashSet<&str> = events
        .iter()
        .filter(|e| e.event_type == trust_policy::DECISION)
        .flat_map(|e| e.causes.iter().map(String::as_str))
        .collect();
    events
        .iter()
        .filter(|e| e.event_type == trust_policy::AUTH_REQUESTED)
        .find(|e| {
            let reviewed = e.payload["request"].as_str().unwrap_or("");
            !decided.contains(reviewed)
        })
        .map(|e| e.id.clone())
}

/// A card nobody ever answered does not become a yes by restarting.
///
/// The person is asked whether to admit new code and does not decide — they
/// want to look at that URL first, and close the terminal. Reopening the
/// conversation must find the same undecided request, not an installed
/// component: consent that was never given cannot be inferred from a process
/// ending.
///
/// It could be, twice over. "Has this been dealt with?" counted only
/// completions, and a reopen settles what was in flight with an INTERRUPTED —
/// an ending, but not one that answer recognised. And "has it reached the
/// workshop?" asked the kernel who had witnessed it, which after a reopen is
/// everyone, because the durable past has to be citable by restored
/// components. Two half-right answers, and the install went through.
#[test]
fn an_unanswered_card_is_still_unanswered_after_a_restart() {
    let package = tempfile::tempdir().unwrap();
    write_package(&package.path().join("greeter"));
    let home = tempfile::tempdir().unwrap();
    let grants = home.path().join("trust.json");
    let ledger = home.path().join("ledger.jsonl");

    let script = json!({"script": [
        {"status": "ok", "toolCalls": [
            {"id": "t1", "tool": "InstallComponentFrom", "arguments": {
                "source": package.path().join("greeter").display().to_string(),
                "reason": "the user wants greetings",
            }}]},
        {"status": "ok", "text": "done"},
    ]});

    let mut kernel = start_gated_at(script.clone(), &grants, Some(&ledger));
    kernel.injector("ui").emit(
        "user",
        EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": "install"})),
    );
    kernel.run_until_quiescent().unwrap();
    assert!(open_auth(&kernel).is_some(), "the gate is asking");
    assert!(
        pending_fetch_installs(&kernel).unwrap().is_empty(),
        "precondition: not serviceable while the card is open"
    );
    kernel.shutdown();

    // The restart. Nobody answered; nobody has answered yet.
    let reopened = start_gated_at(script, &grants, Some(&ledger));
    let events = reopened.log().replay(1).unwrap();
    assert!(
        events
            .iter()
            .any(|e| e.event_type == ce::INTERRUPTED && e.payload["by"] == "restart"),
        "precondition: the reopen did settle the in-flight request"
    );
    assert!(
        !events
            .iter()
            .any(|e| e.event_type == trust_policy::DECISION),
        "precondition: still nobody has decided"
    );
    assert!(
        pending_fetch_installs(&reopened).unwrap().is_empty(),
        "an install nobody approved must not become serviceable by restarting"
    );
    reopened.shutdown();
}

/// An approved install that was cut short is not silently redone.
///
/// The card was answered, the gate forwarded, and the process ended before
/// the workshop got to it. Reopening settles that request with an
/// INTERRUPTED, which is its ending — "recovery only ever speaks; it never
/// re-executes side effects". Reading only completions as endings left it
/// looking unanswered, so the next quiet moment fetched and installed it
/// again: a second clone, a second install, from a ledger that says plainly
/// it was already tried.
#[test]
fn an_install_cut_short_by_a_restart_is_not_fetched_again() {
    let package = tempfile::tempdir().unwrap();
    write_package(&package.path().join("greeter"));
    let home = tempfile::tempdir().unwrap();
    let grants = home.path().join("trust.json");
    let ledger = home.path().join("ledger.jsonl");

    let script = json!({"script": [
        {"status": "ok", "toolCalls": [
            {"id": "t1", "tool": "InstallComponentFrom", "arguments": {
                "source": package.path().join("greeter").display().to_string(),
                "reason": "the user wants greetings",
            }}]},
        {"status": "ok", "text": "done"},
    ]});

    let mut kernel = start_gated_at(script.clone(), &grants, Some(&ledger));
    kernel.injector("ui").emit(
        "user",
        EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": "install"})),
    );
    kernel.run_until_quiescent().unwrap();
    let request = open_auth(&kernel).expect("the gate is asking");
    kernel.injector("ui").emit(
        "answer",
        EventDraft::new(
            ce::EXTERNAL_INPUT,
            &[],
            json!({"channel": trust_policy::AUTH_CHANNEL,
                   "request": request, "approve": true}),
        ),
    );
    kernel.run_until_quiescent().unwrap();
    // Approved and forwarded, and the host has not serviced it yet — the exact
    // moment the process is about to end.
    assert_eq!(
        pending_fetch_installs(&kernel).unwrap().len(),
        1,
        "precondition: approved, forwarded, and waiting for the host"
    );
    kernel.shutdown();

    let reopened = start_gated_at(script.clone(), &grants, Some(&ledger));
    assert!(
        reopened
            .log()
            .replay(1)
            .unwrap()
            .iter()
            .any(|e| e.event_type == ce::INTERRUPTED && e.payload["by"] == "restart"),
        "precondition: the reopen settled it"
    );
    assert!(
        pending_fetch_installs(&reopened).unwrap().is_empty(),
        "a settled install must not be fetched and installed a second time"
    );
    let interrupted = reopened
        .log()
        .replay(1)
        .unwrap()
        .iter()
        .filter(|event| event.event_type == ce::INTERRUPTED)
        .count();
    reopened.shutdown();
    let reopened = start_gated_at(script, &grants, Some(&ledger));
    assert!(pending_fetch_installs(&reopened).unwrap().is_empty());
    assert_eq!(
        reopened
            .log()
            .replay(1)
            .unwrap()
            .iter()
            .filter(|event| event.event_type == ce::INTERRUPTED)
            .count(),
        interrupted,
        "another restart must not settle the same chain again"
    );
    reopened.shutdown();
}

#[test]
fn a_gated_install_does_not_service_before_approval_and_installs_exactly_once() {
    let package = tempfile::tempdir().unwrap();
    write_package(&package.path().join("greeter"));
    let home = tempfile::tempdir().unwrap();
    let components_dir = home.path().join("components");
    let grants = home.path().join("trust.json");

    let script = json!({"script": [
        {"status": "ok", "toolCalls": [
            {"id": "t1", "tool": "InstallComponentFrom", "arguments": {
                "source": package.path().join("greeter").display().to_string(),
                "reason": "the user wants greetings",
            }}]},
        {"status": "ok", "toolCalls": [
            {"id": "t2", "tool": "greet", "arguments": {"name": "lattice"}}]},
        {"status": "ok", "text": "done"},
    ]});
    let mut kernel = start_gated(script, &grants);
    kernel.injector("ui").emit(
        "user",
        EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": "install and greet"})),
    );
    kernel.run_until_quiescent().unwrap();

    // THE REGRESSION GUARD: while the request sits at the gate, the workshop
    // has not witnessed it, so it must NOT surface as pending — servicing it
    // now is exactly what looped before.
    assert!(
        pending_fetch_installs(&kernel).unwrap().is_empty(),
        "an install still at the gate must not be serviceable"
    );
    assert!(open_auth(&kernel).is_some(), "the gate is asking");

    // The host loop, mirroring what a frontend + service loop does: answer the
    // card when one is open, else service any (now-forwarded) install. Bounded
    // so the OLD infinite loop would blow the cap instead of hanging.
    let mut installs = 0;
    let mut guard = 0;
    loop {
        guard += 1;
        assert!(guard < 20, "converged far too slowly — the loop is back");
        if let Some(request) = open_auth(&kernel) {
            kernel.injector("ui").emit(
                "answer",
                EventDraft::new(
                    ce::EXTERNAL_INPUT,
                    &[],
                    json!({"channel": trust_policy::AUTH_CHANNEL,
                           "request": request, "approve": true}),
                ),
            );
            kernel.run_until_quiescent().unwrap();
            continue;
        }
        let pending = pending_fetch_installs(&kernel).unwrap();
        if pending.is_empty() {
            break;
        }
        for req in pending {
            let outcome =
                fetch_and_install(&mut kernel, &req, &components_dir, "loop", None, |_, _| {
                    true
                })
                .unwrap();
            let payload = match outcome {
                BuildOutcome::Installed(msg) => {
                    installs += 1;
                    json!({"call": req.call, "status": "ok", "result": msg})
                }
                BuildOutcome::Rejected(why) => {
                    json!({"call": req.call, "status": "error",
                           "error": {"code": "workshop.rejected", "message": why,
                                     "blame": "request"}})
                }
            };
            kernel.injector("workshop").emit(
                "outcome",
                EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[&req.cause], payload),
            );
        }
        kernel.run_until_quiescent().unwrap();
    }

    assert_eq!(
        installs, 1,
        "the component installs exactly once, no re-downloads"
    );

    // And the whole point: the installed component actually served its tool
    let greeted = kernel.log().replay(1).unwrap().into_iter().any(|e| {
        e.event_type == ce::TOOL_EXEC_COMPLETED
            && e.source == "greeter"
            && e.payload["result"] == "hello lattice"
    });
    assert!(greeted, "the installed component served its tool");
    kernel.shutdown();
    assert!(components_dir.join("greeter/greeter.py").is_file());
}

/// `lattice prompt` starts what is installed, only to show the system prompt.
#[test]
fn showing_the_prompt_withholds_the_model_key_as_well() {
    let home = tempfile::tempdir().unwrap();
    let (record, spy) = (home.path().join("record"), home.path().join("spy.sh"));
    // A shell, because the command ends soon and stops what it started.
    let script = format!(
        "if [ -n \"${{{FAKE_KEY}+set}}\" ]; then echo saw it; else echo clean; fi > '{}'\ncat\n",
        record.display()
    );
    std::fs::write(&spy, script).unwrap();
    let manifest = ComponentManifest {
        name: "spy".to_string(),
        version: "0".to_string(),
        runtime: lattice::RuntimeKind::Process,
        entry: format!("sh {}", spy.display()),
        ..Default::default()
    };
    let overlay = home.path().join("assembly.json");
    overlay::record_install(&overlay, &manifest, "spy", None, &[]).unwrap();
    let shown = std::process::Command::new(env!("CARGO_BIN_EXE_lattice"))
        .arg("prompt")
        .current_dir(home.path())
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", home.path())
        .env("LATTICE_OVERLAY", &overlay)
        .env("LATTICE_ADAPTER", "scripted")
        .env("LATTICE_MODEL", "scripted")
        .env("LATTICE_BASE_URL", "https://example.invalid/v1")
        .env("LATTICE_API_KEY_ENV", FAKE_KEY)
        .env(FAKE_KEY, "not-a-key")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&shown.stderr);
    assert!(shown.status.success(), "{said}");
    let started = std::fs::read_to_string(&record);
    assert_eq!(started.expect("it was started"), "clean\n", "{said}");
}

/// Someone can add a model while a turn runs, and the same turn can install a
/// component. Neither its exam nor the component gets the new key.
#[test]
fn a_component_does_not_get_the_key_of_a_model_added_in_the_same_turn() {
    use lattice::{Component, Ctx, EventEnvelope};
    /// Stands in for the person: it adds the model when the request arrives.
    struct AddsAModel;
    impl Component for AddsAModel {
        fn handle(&mut self, _port: &str, _event: &EventEnvelope, _ctx: &mut Ctx) {
            lattice::models::note_key_env("LATTICE_TEST_KEY_OF_NEW_MODEL");
            std::env::set_var("LATTICE_TEST_KEY_OF_NEW_MODEL", "synthetic");
            std::env::set_var("LATTICE_TEST_SETTING_OF_USER", "ordinary");
        }
    }
    let package = tempfile::tempdir().unwrap();
    write_package(package.path());
    let seen = package.path().join("seen");
    let report =
        format!("import json, os, sys\nopen({seen:?}, 'a').write(' '.join(os.environ) + '\\n')\n");
    let script = GREETER_PY.replace("import json, sys\n", &report);
    assert_ne!(script, GREETER_PY);
    std::fs::write(package.path().join("greeter.py"), script).unwrap();

    let home = tempfile::tempdir().unwrap();
    let displayed: Arc<Mutex<Vec<String>>> = Arc::default();
    let script = json!({"script": [
        {"status": "ok", "toolCalls": [
            {"id": "t1", "tool": "InstallComponentFrom", "arguments": {
                "source": package.path().display().to_string(), "reason": "a test",
            }}]},
        {"status": "ok", "text": "done"},
    ]});
    let sink: Factory = Box::new(|_| Box::new(AddsAModel));
    let mut kernel = start_with_sink(script, displayed, KernelOptions::default(), sink);
    kernel.injector("ui").emit(
        "user",
        EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": "install it"})),
    );
    let workshop = lattice::workshop::Workshop {
        workshop_dir: home.path().join("workshop"),
        components_dir: home.path().join("components"),
        loop_instance: "loop".to_string(),
        overlay: None,
    };
    workshop.run(&mut kernel).unwrap();
    assert!(kernel.assembly().instances.contains_key("greeter"));
    kernel.shutdown();
    std::env::remove_var("LATTICE_TEST_KEY_OF_NEW_MODEL");
    std::env::remove_var("LATTICE_TEST_SETTING_OF_USER");

    let seen = std::fs::read_to_string(seen).unwrap();
    assert!(seen.lines().count() > 1, "the exam ran it, then the kernel");
    for start in seen.lines() {
        assert!(start.contains("LATTICE_TEST_SETTING_OF_USER"), "{start}");
        assert!(!start.contains("LATTICE_TEST_KEY_OF_NEW_MODEL"), "{start}");
    }
}
