//! The protocol for components in a process of their own (docs/contracts/06),
//! held in place from both ends: components written against version 1 have to
//! pass its exam on every later core, and what the core sends and accepts has
//! to match the sample lines that component authors work from.
#![cfg(unix)]

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use lattice_core::conformance::{examine_bridge, examine_tool_provider, ExamOptions};
use lattice_core::{core_events as ce, *};
use serde_json::{json, Value};

const FROM_CORE: &str = include_str!("../../../tests/fixtures/bridge/v1/core.jsonl");
const FROM_COMPONENT: &str = include_str!("../../../tests/fixtures/bridge/v1/component.jsonl");
const QUESTIONS: &str =
    include_str!("../../../tests/fixtures/bridge/v1/history.read.component.jsonl");
const ANSWERS: &str = include_str!("../../../tests/fixtures/bridge/v1/history.read.core.jsonl");
const SCHEMAS: [(&str, &str); 9] = [
    ("read", include_str!("../../../schemas/bridge/read.json")),
    (
        "readResult",
        include_str!("../../../schemas/bridge/readResult.json"),
    ),
    ("hello", include_str!("../../../schemas/bridge/hello.json")),
    (
        "deliver",
        include_str!("../../../schemas/bridge/deliver.json"),
    ),
    (
        "cancel",
        include_str!("../../../schemas/bridge/cancel.json"),
    ),
    ("stop", include_str!("../../../schemas/bridge/stop.json")),
    ("emit", include_str!("../../../schemas/bridge/emit.json")),
    (
        "processed",
        include_str!("../../../schemas/bridge/processed.json"),
    ),
    (
        "notice",
        include_str!("../../../schemas/bridge/notice.json"),
    ),
];

struct Quiet;
impl Component for Quiet {
    fn handle(&mut self, _: &str, _: &EventEnvelope, _: &mut Ctx) {}
}

fn tool(entry: String, name: &str) -> ComponentManifest {
    ComponentManifest {
        name: "candidate".into(),
        version: "0".into(),
        runtime: RuntimeKind::Process,
        entry,
        inputs: vec![PortDecl::new("execute", &[ce::TOOL_EXEC_STARTED])],
        outputs: vec![PortDecl::new("outcome", &[ce::TOOL_EXEC_COMPLETED])],
        implements: vec!["tool-provider".into()],
        tools: vec![json!({"name": name})],
        ..Default::default()
    }
}

fn script(directory: &Path, name: &str, body: &str) -> String {
    let path = directory.join(format!("{name}.py"));
    std::fs::write(&path, body).unwrap();
    format!("python3 {}", path.display())
}

fn start(candidate: ComponentManifest, config: Value) -> Kernel {
    start_observing(candidate, config, ForeignReaders::default())
}

/// The candidate, and a driver that can send it messages, tool calls, and
/// interruptions.
fn start_observing(candidate: ComponentManifest, config: Value, foreign: ForeignReaders) -> Kernel {
    let driver = ComponentManifest {
        name: "driver".into(),
        version: "0".into(),
        entry: "builtin:driver".into(),
        outputs: vec![
            PortDecl::new("out", &[ce::TOOL_EXEC_STARTED]),
            PortDecl::new("stop", &[ce::INTERRUPTED]),
            PortDecl::new("user", &[ce::USER_MESSAGE]),
        ],
        ..Default::default()
    };
    let mut wires = vec![Wire::new("driver.out", "candidate.execute")];
    if candidate.inputs.iter().any(|port| port.name == "control") {
        wires.push(Wire::new("driver.stop", "candidate.control"));
    }
    let assembly = AssemblyManifest {
        instances: [
            ("driver".into(), ComponentInstance::new("driver", None)),
            (
                "candidate".into(),
                ComponentInstance::new("candidate", Some(config)),
            ),
        ]
        .into(),
        wires,
    };
    let registry = [
        ("driver".to_string(), driver),
        ("candidate".to_string(), candidate),
    ]
    .into();
    let mut factories: HashMap<String, Factory> = HashMap::new();
    factories.insert("driver".into(), Box::new(|_| Box::new(Quiet)));
    let options = KernelOptions {
        stream: Some("fixture".into()),
        ..Default::default()
    };
    Kernel::start_with_foreign(&assembly, &registry, &mut factories, options, foreign).unwrap()
}

fn call(kernel: &Kernel, call: &str, tool: &str, arguments: Value) {
    kernel.injector("driver").emit(
        "out",
        EventDraft::new(
            ce::TOOL_EXEC_STARTED,
            &[],
            json!({"call": call, "tool": tool, "arguments": arguments}),
        ),
    );
}

fn lines(text: &str) -> Vec<Value> {
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// The one key that says what a line is.
fn kind(line: &Value) -> &str {
    let fields = line.as_object().unwrap();
    assert_eq!(fields.len(), 1, "{line}");
    fields.keys().next().unwrap()
}

fn fits(line: &Value) -> bool {
    let (_, schema) = SCHEMAS
        .iter()
        .find(|(name, _)| *name == kind(line))
        .unwrap();
    let envelope: Value =
        serde_json::from_str(include_str!("../../../schemas/envelope.json")).unwrap();
    // `../envelope.json`, seen from schemas/bridge/.
    let registry = jsonschema::Registry::new()
        .add("test:///schemas/envelope.json", envelope)
        .unwrap()
        .prepare()
        .unwrap();
    jsonschema::options()
        .with_base_uri(format!("test:///schemas/bridge/{}.json", kind(line)))
        .with_registry(&registry)
        .build(&serde_json::from_str(schema).unwrap())
        .unwrap()
        .is_valid(line)
}

#[test]
fn components_written_for_version_1_still_pass() {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/components");
    for (file, name) in [
        ("v1_minimal.py", "echo"),
        ("lazy_probe.py", "echo"),
        ("hash_tool.py", "sha256"),
    ] {
        let manifest = tool(format!("python3 {}", examples.join(file).display()), name);
        assert_eq!(
            examine_bridge(&manifest, &Default::default()),
            Vec::<String>::new(),
            "{file}"
        );
        assert_eq!(
            examine_tool_provider(&manifest, None, name, &Default::default()),
            Vec::<String>::new(),
            "{file}"
        );
    }
}

/// Reads lines and calls `on(message)` for each, which is all a component does.
/// What differs is what each of them gets wrong.
const FRAME: &str = r#"
import json, sys, time
def say(line): print(json.dumps(line), flush=True)
def emit(event, port="outcome", type="core.tool.exec_completed", causes=None, payload=None):
    say({"emit": {"port": port, "type": type, "causes": causes or [event["id"]],
                  "payload": payload or {"call": "exam", "status": "ok"}}})
def done(): say({"processed": True})
seen = 0
def run(on):
    for line in sys.stdin:
        message = json.loads(line)
        if "stop" in message: break
        on(message)
"#;

#[test]
fn the_exam_names_what_a_component_gets_wrong() {
    let cases = [
        (
            "right",
            "if 'deliver' in m: emit(m['deliver']['event']); done()",
            "",
        ),
        (
            "unknown_line",
            "if 'hello' not in m: m['deliver']; done()",
            "closed its output",
        ),
        (
            "unknown_field",
            "if 'deliver' in m: assert 'exam' not in m['deliver']['event']; done()",
            "closed its output",
        ),
        (
            "silent_once",
            "global seen\n    if 'deliver' in m:\n        seen += 1\n        if seen == 1: done()",
            "no `processed`",
        ),
        (
            "twice",
            "if 'deliver' in m: done(); done()",
            "more than one `processed`",
        ),
        (
            "lingers",
            "if 'deliver' in m: done()\nrun(on)\ntime.sleep(600)",
            "did not exit",
        ),
        (
            "port",
            "if 'deliver' in m: emit(m['deliver']['event'], port='x'); done()",
            "\"x\", which it does not declare",
        ),
        (
            "type",
            "if 'deliver' in m: emit(m['deliver']['event'], type='core.input.wake'); done()",
            "does not declare that",
        ),
        (
            "cause",
            "if 'deliver' in m: emit(m['deliver']['event'], causes=['ev_1']); done()",
            "never delivered",
        ),
        (
            "payload",
            "if 'deliver' in m: emit(m['deliver']['event'], payload={'status': 'fine'}); done()",
            "is not valid",
        ),
        (
            "asks_undeclared",
            "if 'deliver' in m: say({'read': {'req': 1, 'op': 'page'}}); done()",
            "without declaring",
        ),
        // Asks without end, and never looks at an answer.
        (
            "asks_forever",
            "if 'deliver' in m:\n        done()\n        while True: say({'read': {'req': 1, 'op': 'page'}})",
            "no `processed`",
        ),
        ("one_for_two", "global seen\n    if 'deliver' in m:\n        seen += 1\n        if seen == 1: done(); done()", "more than one `processed`"),
        ("bare_cause", "if 'deliver' in m: say({'emit': {'port': 'outcome', 'type': 'core.tool.exec_completed', 'causes': m['deliver']['event']['id'], 'payload': {'status': 'ok'}}}); done()", "does not fit its schema"),
    ];
    let directory = tempfile::tempdir().unwrap();
    // At the same time, because some of them have to run out of time.
    std::thread::scope(|scope| {
        for (name, body, expected) in cases {
            let source = format!("{FRAME}def on(m):\n    {body}\nrun(on)\n");
            let mut manifest = tool(script(directory.path(), name, &source), "exam");
            manifest.handle_timeout_ms = Some(5_000);
            if name == "asks_forever" {
                manifest.bridge_features = vec!["history.read".into()];
            }
            scope.spawn(move || {
                let problems = examine_bridge(&manifest, &Default::default());
                if expected.is_empty() {
                    assert_eq!(problems, Vec::<String>::new(), "{name}");
                } else {
                    assert_eq!(problems.len(), 1, "{name}: {problems:?}");
                    assert!(problems[0].contains(expected), "{name}: {problems:?}");
                }
            });
        }
    });
}

#[test]
fn the_exam_knows_its_limits() {
    let directory = tempfile::tempdir().unwrap();
    // Leaves something running that holds its output open.
    let source = format!(
        "{FRAME}import subprocess\nhelper = subprocess.Popen(['sleep', '30'], start_new_session=True)\n\
         open(sys.argv[1], 'w').write(str(helper.pid))\nrun(lambda m: 'deliver' in m and done())"
    );
    let pid = directory.path().join("pid");
    let entry = script(directory.path(), "helper", &source);
    let manifest = tool(format!("{entry} {}", pid.display()), "exam");
    let begun = std::time::Instant::now();
    assert_eq!(
        examine_bridge(&manifest, &Default::default()),
        Vec::<String>::new()
    );
    assert!(begun.elapsed().as_secs() < 25);
    let pid = std::fs::read_to_string(pid).unwrap();
    std::process::Command::new("kill")
        .arg(pid)
        .status()
        .unwrap();

    // Sees its config, and not what the environment must keep from it.
    let source = format!(
        "{FRAME}import os\ndef on(m):\n    if 'hello' in m: assert m['hello']['config'] == {{'a': 1}} and 'PATH' not in os.environ\n    \
         if 'deliver' in m: done()\nrun(on)"
    );
    let manifest = tool(script(directory.path(), "config", &source), "exam");
    let options = ExamOptions {
        config: Some(json!({"a": 1})),
        child_env_deny: vec!["PATH".into()],
        ..Default::default()
    };
    assert_eq!(examine_bridge(&manifest, &options), Vec::<String>::new());
    let problems = examine_bridge(&manifest, &Default::default());
    assert_eq!(problems.len(), 1, "{problems:?}");

    let missing = tool("/does/not/exist".into(), "exam");
    let problems = examine_bridge(&missing, &Default::default());
    assert!(problems[0].contains("could not be started"), "{problems:?}");
}

#[test]
fn a_type_of_ones_own_is_examined_when_there_is_a_sample_of_it() {
    let directory = tempfile::tempdir().unwrap();
    let source = format!("{FRAME}run(lambda m: m.get('deliver') and (emit(m['deliver']['event'], port='x'), done()))");
    let mut manifest = tool(script(directory.path(), "own", &source), "exam");
    manifest.inputs = vec![PortDecl::new("own", &["theirs.happened"])];
    manifest.events = vec![
        EventTypeDecl::new("theirs.happened", "").with_schema(json!({
            "type": "object", "required": ["what"]
        })),
    ];
    assert_eq!(
        examine_bridge(&manifest, &Default::default()),
        Vec::<String>::new()
    );
    let sample = |payload| ExamOptions {
        samples: vec![EventDraft::new("theirs.happened", &[], payload)],
        ..Default::default()
    };
    let problems = examine_bridge(&manifest, &sample(json!({"what": "it"})));
    assert!(problems[0].contains("does not declare"), "{problems:?}");
    let problems = examine_bridge(&manifest, &sample(json!({})));
    assert!(problems[0].contains("the sample"), "{problems:?}");
}

#[test]
fn a_component_that_speaks_another_version_is_refused_alone() {
    let directory = tempfile::tempdir().unwrap();
    let started = directory.path().join("started");
    let later = ComponentManifest {
        name: "later".into(),
        bridge: Some(2),
        ..tool(format!("touch {}", started.display()), "other")
    };
    let problems = examine_bridge(&later, &Default::default());
    assert_eq!(
        problems,
        ["speaks bridge protocol v2, but this core supports only v1"]
    );

    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/components");
    let entry = format!("python3 {}", examples.join("v1_minimal.py").display());
    let mut current = tool(entry, "echo");
    current.bridge = Some(1);
    current.bridge_features = vec!["not.known.here".into()];
    let mut kernel = start(current, Value::Null);
    let wires = [Wire::new("driver.out", "later.execute")];
    let refused = kernel.install(later, "later", None, &wires, "to try it", &[]);
    let Err(KernelError::Inspection(issues)) = refused else {
        panic!("{refused:?}");
    };
    assert_eq!(issues.len(), 1);
    assert!(issues[0].problem.contains("v2"), "{issues:?}");
    assert!(!started.exists(), "it must not run at all");

    call(&kernel, "c1", "echo", json!({"text": "still here"}));
    kernel.run_until_quiescent().unwrap();
    let log = kernel.log().replay(1).unwrap();
    let answer = log.iter().find(|e| e.event_type == ce::TOOL_EXEC_COMPLETED);
    assert_eq!(answer.unwrap().payload["result"], "still here");
    kernel.shutdown();
}

/// Writes down every line it gets. Answers "hold" only once it is cancelled.
const RECORDER: &str = r#"
import json, signal, sys
# On a busy machine it may need longer than that to write down `stop`.
signal.signal(signal.SIGTERM, signal.SIG_IGN)
with open(sys.argv[1], "w") as record:
    for line in sys.stdin:
        record.write(line)
        record.flush()
        message = json.loads(line)
        if "stop" in message:
            break
        event = message.get("deliver", {}).get("event")
        if "cancel" in message or event and event["payload"].get("tool") != "hold":
            print('{"processed": true}', flush=True)
"#;

#[test]
fn the_core_sends_what_the_samples_show() {
    let directory = tempfile::tempdir().unwrap();
    let record: PathBuf = directory.path().join("record");
    let entry = script(directory.path(), "recorder", RECORDER);
    let mut manifest = tool(format!("{entry} {}", record.display()), "echo");
    manifest.tools.push(json!({"name": "hold"}));
    manifest
        .inputs
        .push(PortDecl::new("control", &[ce::INTERRUPTED]));
    manifest.bridge_features = vec!["not.known.here".into()];
    let mut kernel = start(manifest, json!({"greeting": "hi"}));
    call(&kernel, "c1", "echo", json!({"text": "hello"}));
    kernel.run_until_quiescent().unwrap();
    let log = kernel.log().replay(1).unwrap();
    let first = log.iter().find(|e| e.event_type == ce::TOOL_EXEC_STARTED);
    let mut stop = EventDraft::new(
        ce::INTERRUPTED,
        &[&first.unwrap().id],
        json!({"by": "user"}),
    );
    stop.reason = Some("The user pressed stop".into());
    stop.origin = Some(StreamRef {
        stream: "other".into(),
        event: "ev_9_3d4e5f60".into(),
    });
    call(&kernel, "c2", "hold", json!({}));
    kernel.injector("driver").emit("stop", stop);
    kernel.run_until_quiescent().unwrap();
    kernel.shutdown();

    let sent = std::fs::read_to_string(&record).unwrap();
    // Ids and times are new in every run.
    let mut names: HashMap<String, Value> = HashMap::new();
    let mut sent = lines(&sent);
    let samples = lines(FROM_CORE);
    for (line, sample) in sent.iter_mut().zip(&samples) {
        assert!(fits(line), "{line}");
        if let Some(event) = line.pointer_mut("/deliver/event") {
            let shown = &sample["deliver"]["event"];
            names.insert(event["id"].as_str().unwrap().into(), shown["id"].clone());
            event["id"] = shown["id"].clone();
            event["time"] = shown["time"].clone();
            for cause in event["causes"].as_array_mut().unwrap() {
                *cause = names[cause.as_str().unwrap()].clone();
            }
        }
    }
    assert_eq!(sent, samples);
}

/// Answers with the lines it finds in a file, about the event it was given.
const SPEAKER: &str = r#"
import json, sys
for line in sys.stdin:
    message = json.loads(line)
    if "stop" in message:
        break
    if "deliver" in message:
        said = open(sys.argv[1]).read()
        print(said.replace("ev_2_0a1b2c3d", message["deliver"]["event"]["id"]), end="", flush=True)
"#;

#[test]
fn the_core_understands_what_the_samples_show() {
    let directory = tempfile::tempdir().unwrap();
    let said = directory.path().join("said");
    std::fs::write(&said, FROM_COMPONENT).unwrap();
    let entry = script(directory.path(), "speaker", SPEAKER);
    let mut manifest = tool(format!("{entry} {}", said.display()), "echo");
    manifest
        .outputs
        .push(PortDecl::new("note", &["fixture.decided"]));
    manifest.events = vec![EventTypeDecl::decision("fixture.decided", "")];
    let mut kernel = start(manifest, Value::Null);
    let notices = Arc::new(Mutex::new(Vec::new()));
    let heard = Arc::clone(&notices);
    kernel.set_notice_handler(move |_, payload| heard.lock().unwrap().push(payload.clone()));
    call(&kernel, "c1", "echo", json!({"text": "hello"}));
    kernel.run_until_quiescent().unwrap();
    let log = kernel.log().replay(1).unwrap();
    kernel.shutdown();

    let asked = log.iter().find(|e| e.event_type == ce::TOOL_EXEC_STARTED);
    let said = FROM_COMPONENT.replace("ev_2_0a1b2c3d", &asked.unwrap().id);
    let recorded = log.iter().filter(|event| event.source == "candidate");
    let mut recorded = recorded.map(|event| serde_json::to_value(event).unwrap());
    for line in lines(&said) {
        match kind(&line) {
            "emit" => {
                let event = recorded.next().unwrap();
                for field in ["type", "causes", "payload", "reason", "origin"] {
                    assert_eq!(event[field], line["emit"][field], "{field}");
                }
            }
            "notice" => assert_eq!(notices.lock().unwrap().remove(0), line["notice"]),
            other => assert_eq!(other, "processed"),
        }
    }
    assert_eq!(recorded.next(), None);
}

#[test]
fn every_kind_of_line_has_a_schema_and_a_sample_that_fits_it() {
    let samples = [FROM_CORE, FROM_COMPONENT, QUESTIONS, ANSWERS]
        .map(lines)
        .concat();
    let shown: BTreeSet<&str> = samples.iter().map(kind).collect();
    assert_eq!(shown, SCHEMAS.iter().map(|(name, _)| *name).collect());
    for sample in &samples {
        assert!(fits(sample), "{sample}");
    }
    let absent = json!({"req": 1, "op": "page", "before": null, "types": null, "limit": null, "stream": null});
    assert!(fits(&json!({"read": absent})));
    // Some languages write an empty list as null.
    assert!(fits(
        &json!({"emit": {"port": "outcome", "type": "t", "payload": {}, "causes": null}})
    ));
    for wrong in [
        json!({"hello": {"instance": "a", "stream": "s", "config": null}}),
        json!({"deliver": {"port": "execute"}}),
        json!({"deliver": {"port": "execute", "event": {"id": "ev_1"}}}),
        json!({"emit": {"port": "outcome", "payload": {}}}),
        json!({"emit": {"port": "outcome", "type": "t", "payload": {}, "causes": "ev_1"}}),
        json!({"processed": false}),
        json!({"notice": "text"}),
        json!({"read": {"req": 1}}),
        json!({"read": {"req": 1, "op": "get"}}),
        json!({"read": {"req": 1, "op": "erase"}}),
        json!({"read": {"req": 1, "op": "page", "limit": 0}}),
        json!({"readResult": {"req": 1}}),
        json!({"readResult": {"req": 1, "event": null, "events": []}}),
    ] {
        assert!(!fits(&wrong), "{wrong}");
    }
}

/// Asks the questions in a file once it is greeted or once it has a delivery,
/// and writes down every line it gets. It goes on only when it has as many
/// answers as it wants.
const ASKER: &str = r#"
import json, signal, sys
signal.signal(signal.SIGTERM, signal.SIG_IGN)
questions, when, wanted = sys.argv[1], sys.argv[3], int(sys.argv[4])
record = open(sys.argv[2], "w")
def lines():
    for line in sys.stdin:
        record.write(line)
        record.flush()
        yield json.loads(line)
incoming = lines()
for message in incoming:
    if "stop" in message:
        break
    if when in message:
        id = message.get("deliver", {}).get("event", {}).get("id", "")
        print(open(questions).read().replace("ev_2_0a1b2c3d", id), end="", flush=True)
        while wanted:
            wanted -= "readResult" in next(incoming)
    if "deliver" in message:
        print('{"processed": true}', flush=True)
"#;

/// What a component is sent when it asks these questions, and the one event it
/// was given.
fn asked(
    questions: &str,
    when: &str,
    wanted: usize,
    features: &[&str],
    foreign: ForeignReaders,
) -> (Vec<Value>, EventEnvelope) {
    let directory = tempfile::tempdir().unwrap();
    let path = |name| directory.path().join(name).display().to_string();
    let (from, to) = (path("questions"), path("record"));
    std::fs::write(&from, questions).unwrap();
    let entry = script(directory.path(), "asker", ASKER);
    let mut manifest = tool(format!("{entry} {from} {to} {when} {wanted}"), "echo");
    manifest.bridge_features = features.iter().map(|name| name.to_string()).collect();
    manifest.handle_timeout_ms = Some(10_000);
    let mut kernel = start_observing(manifest, Value::Null, foreign);
    call(&kernel, "c1", "echo", json!({"text": "hello"}));
    kernel.run_until_quiescent().unwrap();
    let log = kernel.log().replay(1).unwrap();
    kernel.shutdown();
    let call = log.iter().find(|e| e.event_type == ce::TOOL_EXEC_STARTED);
    let got = lines(&std::fs::read_to_string(to).unwrap());
    (got, call.unwrap().clone())
}

const HISTORY: [&str; 1] = ["history.read"];

fn answers(got: &[Value]) -> Vec<&Value> {
    got.iter()
        .filter(|line| kind(line) == "readResult")
        .collect()
}

#[test]
fn history_is_read_as_the_samples_show() {
    let samples = lines(ANSWERS);
    let (got, call) = asked(
        QUESTIONS,
        "deliver",
        samples.len(),
        &HISTORY,
        Default::default(),
    );
    assert_eq!(got[0]["hello"]["features"], json!(HISTORY));
    let answers = answers(&got);
    assert_eq!(answers.len(), samples.len());
    for (answer, sample) in answers.into_iter().zip(samples) {
        assert!(fits(answer), "{answer}");
        let answer = answer.to_string().replace(&call.id, "ev_2_0a1b2c3d");
        let answer = answer.replace(&call.time, "2026-12-21T08:00:02Z");
        assert_eq!(serde_json::from_str::<Value>(&answer).unwrap(), sample);
    }
}

#[test]
fn a_component_that_did_not_declare_the_feature_gets_no_answer() {
    let (got, _) = asked(QUESTIONS, "deliver", 0, &[], Default::default());
    let kinds: Vec<&str> = got.iter().map(kind).collect();
    assert_eq!(kinds, ["hello", "deliver", "stop"]);
    assert_eq!(got[0]["hello"]["features"], json!([]));
}

#[test]
fn reading_works_before_the_first_delivery_and_from_an_observed_stream() {
    // It ends without an answer, but not before the greeting has been written: a
    // process that is gone by then fails the start.
    let mut other = start(tool("sed -n 1q".into(), "echo"), Value::Null);
    call(&other, "theirs", "echo", json!({}));
    other.run_until_quiescent().unwrap();
    let foreign = Arc::new([("other".to_string(), other.log().reader())].into());
    let questions = [
        json!({"req": "a", "op": "page", "stream": "other", "types": [ce::TOOL_EXEC_STARTED]}),
        json!({"req": "b", "op": "page", "limit": 1, "before": 99}),
        json!({"req": "c", "op": "page", "limit": -1}),
        json!({"req": "d", "op": "page", "types": "all"}),
        json!({"req": "e", "op": "erase"}),
    ];
    let text = questions
        .map(|read| format!("{}\n", json!({"read": read})))
        .concat();
    let (got, _) = asked(&text, "hello", 5, &HISTORY, foreign);
    let answers = answers(&got);
    let theirs = &answers[0]["readResult"]["events"];
    assert_eq!(theirs[0]["payload"]["call"], "theirs");
    let newest = &answers[1]["readResult"]["events"];
    assert_eq!(newest.as_array().unwrap().len(), 1);
    for (answer, req) in answers[2..].iter().zip(["c", "d", "e"]) {
        assert_eq!(answer["readResult"]["error"]["code"], "history.bad_request");
        assert_eq!(answer["readResult"]["req"], req);
    }
    other.shutdown();
}

fn recall() -> ComponentManifest {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/components/recall.py");
    let mut manifest = tool(format!("python3 {}", path.display()), "Recall");
    manifest.bridge_features = vec!["history.read".into()];
    manifest
}

#[test]
fn the_example_that_reads_history_passes_with_and_without_the_feature() {
    let mut manifest = recall();
    assert_eq!(
        examine_bridge(&manifest, &Default::default()),
        Vec::<String>::new()
    );
    manifest.bridge_features.clear();
    assert_eq!(
        examine_bridge(&manifest, &Default::default()),
        Vec::<String>::new()
    );
}

#[test]
fn the_example_finds_what_was_said() {
    let mut kernel = start(recall(), Value::Null);
    // More than one page, with the match far back.
    for number in 0..120 {
        let text = match number {
            3 => "The key is under the Blue stone".to_string(),
            _ => format!("Message {number}"),
        };
        let said = EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": text}));
        kernel.injector("driver").emit("user", said);
    }
    call(&kernel, "c1", "Recall", json!({"query": "blue"}));
    kernel.run_until_quiescent().unwrap();
    let log = kernel.log().replay(1).unwrap();
    kernel.shutdown();
    let answer = log.iter().find(|e| e.event_type == ce::TOOL_EXEC_COMPLETED);
    let found = &answer.unwrap().payload["result"];
    assert_eq!(found.as_array().unwrap().len(), 1, "{found}");
    assert_eq!(found[0]["text"], "The key is under the Blue stone");
}

#[test]
fn the_exam_notices_a_component_that_reads_badly() {
    let directory = tempfile::tempdir().unwrap();
    for (name, op, expected) in [
        ("nonsense", "everything", "its `read` line does not fit"),
        // Believes that every answer has events in it.
        (
            "trusting",
            "page",
            "when its history cannot be read, it closed its output",
        ),
    ] {
        let source = format!(
            "{FRAME}def on(m):\n    if 'deliver' in m: say({{'read': {{'req': 1, 'op': '{op}'}}}})\n    \
             if 'readResult' in m: {}; done()\nrun(on)",
            if name == "trusting" { "m['readResult']['events']" } else { "pass" },
        );
        let mut manifest = tool(script(directory.path(), name, &source), "exam");
        manifest.bridge_features = vec!["history.read".into()];
        let problems = examine_bridge(&manifest, &Default::default());
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains(expected), "{problems:?}");
    }
}

/// Closes its input once it has a delivery, and answers that one a little later.
const CLOSER: &str = r#"
import json, os, sys, time
for line in sys.stdin:
    message = json.loads(line)
    if "deliver" in message:
        os.close(0)
        time.sleep(0.3)
        event = message["deliver"]["event"]
        print(json.dumps({"emit": {"port": "outcome", "type": "core.tool.exec_completed",
              "causes": [event["id"]], "payload": {"call": event["payload"]["call"], "status": "ok"}}}))
        print('{"processed": true}', flush=True)
        time.sleep(600)
"#;

#[test]
fn a_component_that_closes_its_input_may_finish_but_gets_nothing_more() {
    let directory = tempfile::tempdir().unwrap();
    // It has no deadline, so only the lost delivery can tell.
    let manifest = tool(script(directory.path(), "closer", CLOSER), "echo");
    let mut kernel = start(manifest, Value::Null);
    call(&kernel, "c1", "echo", json!({}));
    kernel.run_until_quiescent().unwrap();
    let crashed = |kernel: &Kernel| {
        let log = kernel.log().replay(1).unwrap();
        let answers = log
            .iter()
            .filter(|e| e.event_type == ce::TOOL_EXEC_COMPLETED);
        assert_eq!(answers.count(), 1);
        log.iter().any(|e| e.event_type == ce::COMPONENT_CRASHED)
    };
    assert!(!crashed(&kernel));
    call(&kernel, "c2", "echo", json!({}));
    kernel.run_until_quiescent().unwrap();
    assert!(crashed(&kernel));
    kernel.shutdown();
}

/// Every exam for a role withholds what it is told to, and hands on the config.
#[test]
fn an_exam_for_a_role_keeps_to_its_options() {
    use lattice_core::conformance as exams;
    let directory = tempfile::tempdir().unwrap();
    let record = directory.path().join("record");
    // Any variable that is always there will do.
    let body = r#"
import json, os, sys
for line in sys.stdin:
    message = json.loads(line)
    if "hello" in message:
        with open(sys.argv[1], "a") as record:
            record.write(json.dumps(["PATH" in os.environ, message["hello"]["config"]]) + "\n")
    if "deliver" in message:
        print('{"processed": true}', flush=True)
"#;
    let entry = script(directory.path(), "noting", body);
    let candidate = |role: &str| {
        let profile = core_profiles()
            .into_iter()
            .find(|profile| profile.name == role);
        let profile = profile.unwrap();
        ComponentManifest {
            name: "candidate".into(),
            version: "0".into(),
            runtime: RuntimeKind::Process,
            entry: format!("{entry} {}", record.display()),
            inputs: profile.inputs,
            outputs: profile.outputs,
            implements: vec![role.into()],
            ..Default::default()
        }
    };
    let options = ExamOptions {
        child_env_deny: vec!["PATH".into()],
        config: Some(json!({"a": 1})),
        ..Default::default()
    };
    // They fail, because it does nothing. What counts is how it was started.
    exams::examine_model_adapter(&candidate("model-adapter"), None, &options);
    exams::examine_context_manager(&candidate("context-manager"), None, &options);
    exams::examine_tool_provider(&candidate("tool-provider"), None, "any", &options);
    exams::examine_policy(&candidate("policy"), None, &options);
    exams::examine_frontend(&candidate("frontend"), None, &options);
    let started = lines(&std::fs::read_to_string(&record).unwrap());
    assert_eq!(started, vec![json!([false, {"a": 1}]); 5]);
}
