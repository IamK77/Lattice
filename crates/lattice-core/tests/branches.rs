//! Streams that branch from another one, run by real kernels: what the model is
//! shown, what is settled, and that the parent goes on unaffected.
#![cfg(unix)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use lattice_core::unstable::{StreamHost, StreamTemplate};
use lattice_core::{core_events as ce, *};
use serde_json::json;

struct Quiet;
impl Component for Quiet {
    fn handle(&mut self, _: &str, _: &EventEnvelope, _: &mut Ctx) {}
}

/// Answers with everything it was shown. Never answers "wait".
struct Model;
impl Component for Model {
    fn handle(&mut self, _: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        let parts = event.payload["input"]["parts"].as_array().unwrap();
        // By id, from the history of its own stream.
        let ids = parts.iter().filter_map(|part| part["event"].as_str());
        let shown: Vec<EventEnvelope> = ids.map(|id| ctx.log().get(id).unwrap().unwrap()).collect();
        let said = shown
            .iter()
            .filter(|event| event.event_type == ce::USER_MESSAGE);
        let said: Vec<&str> = said
            .map(|event| event.payload["text"].as_str().unwrap())
            .collect();
        if said.last() == Some(&"wait") {
            return;
        }
        let answer = json!({"status": "ok", "text": said.join(", ")});
        ctx.emit(
            "result",
            EventDraft::new(ce::MODEL_CALL_COMPLETED, &[&event.id], answer),
        );
    }
}

fn template() -> StreamTemplate {
    let part = |name: &str, inputs, outputs| ComponentManifest {
        name: name.into(),
        version: "0".into(),
        entry: format!("builtin:{name}"),
        inputs,
        outputs,
        ..Default::default()
    };
    let user = PortDecl::new("user", &[ce::USER_MESSAGE]);
    let request = PortDecl::new("request", &[ce::MODEL_CALL_STARTED]);
    let result = PortDecl::new("result", &[ce::MODEL_CALL_COMPLETED]);
    let manifests = [
        part("ui", vec![], vec![user]),
        part("model", vec![request], vec![result]),
        minimal_loop::manifest(),
        context_gate::manifest(),
    ];
    let names = [
        ("ui", "ui"),
        ("model", "model"),
        ("loop", minimal_loop::NAME),
        ("gate", context_gate::NAME),
    ];
    let mut factories: HashMap<String, Factory> = HashMap::new();
    factories.insert("ui".into(), Box::new(|_| Box::new(Quiet)));
    factories.insert("model".into(), Box::new(|_| Box::new(Model)));
    factories.insert(
        minimal_loop::NAME.into(),
        Box::new(|config| Box::new(minimal_loop::MinimalLoop::from_config(config))),
    );
    factories.insert(
        context_gate::NAME.into(),
        Box::new(|config| Box::new(context_gate::ContextGate::from_config(config))),
    );
    StreamTemplate {
        registry: manifests
            .into_iter()
            .map(|part| (part.name.clone(), part))
            .collect(),
        factories,
        assembly: AssemblyManifest {
            instances: names
                .into_iter()
                .map(|(id, name)| (id.into(), ComponentInstance::new(name, None)))
                .collect(),
            wires: vec![
                Wire::new("ui.user", "loop.input"),
                Wire::new("loop.ask", "gate.ask"),
                Wire::new("gate.forward", "model.request"),
                Wire::new("model.result", "loop.model"),
            ],
        },
    }
}

struct Place(tempfile::TempDir);
impl Place {
    fn at(&self, stream: &str) -> PathBuf {
        self.0.path().join(format!("{stream}.ledger"))
    }

    fn drive(&self, stream: &str) -> StreamDriver {
        let mut template = template();
        let options = KernelOptions {
            stream: Some(stream.into()),
            log_file: Some(self.at(stream)),
            ..Default::default()
        };
        let (assembly, registry) = (&template.assembly, &template.registry);
        StreamDriver::spawn(
            Kernel::start(assembly, registry, &mut template.factories, options).unwrap(),
        )
    }
}

/// Say something and return the answer, which lists all that was said.
fn turn(driver: &StreamDriver, text: &str) -> String {
    let before = driver.reader().snapshot_end();
    say(driver, text);
    let end = driver.wait_turn(before, Duration::from_secs(20)).unwrap();
    end.reply.unwrap().payload["text"].as_str().unwrap().into()
}

fn say(driver: &StreamDriver, text: &str) {
    let said = EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": text}));
    driver.inject("ui", "user", said).unwrap();
}

#[test]
fn a_turn_can_be_done_over_without_losing_the_first_attempt() {
    let place = Place(tempfile::tempdir().unwrap());
    let main = place.drive("main");
    assert_eq!(turn(&main, "one"), "one");
    let before = main.reader().snapshot_end();
    assert_eq!(turn(&main, "two"), "one, two");
    // While the parent is running.
    EventLog::fork(&place.at("main"), before, &place.at("again"), "again").unwrap();
    let again = place.drive("again");
    assert_eq!(turn(&again, "other"), "one, other");
    assert_eq!(turn(&main, "three"), "one, two, three");
    // And once more from the new attempt, after everything was closed.
    let middle = again.reader().snapshot_end();
    main.stop().unwrap();
    again.stop().unwrap();
    EventLog::fork(&place.at("again"), middle, &place.at("third"), "third").unwrap();
    for (stream, history) in [
        ("third", "one, other"),
        ("again", "one, other"),
        ("main", "one, two, three"),
    ] {
        let driver = place.drive(stream);
        assert_eq!(turn(&driver, "last"), format!("{history}, last"));
        driver.stop().unwrap();
    }
}

#[test]
fn a_call_cut_off_by_the_branch_point_is_settled_in_the_branch_only() {
    let place = Place(tempfile::tempdir().unwrap());
    let main = place.drive("main");
    turn(&main, "one");
    let events = main.subscribe();
    say(&main, "wait");
    let call = loop {
        match events.recv_timeout(Duration::from_secs(20)).unwrap() {
            DriverEvent::Appended(event)
                if event.event_type == ce::MODEL_CALL_STARTED && event.source == "gate" =>
            {
                break event
            }
            _ => {}
        }
    };
    let grown = main.reader().snapshot_end();
    EventLog::fork(&place.at("main"), call.seq, &place.at("again"), "again").unwrap();
    let again = place.drive("again");
    // One ending for the whole chain, on the request of the loop.
    let settled = |reader: LogReader| {
        let found = reader.scan_back_types(&[ce::INTERRUPTED], |event, _| {
            Ok((event.causes == call.causes).then(|| event.clone()))
        });
        found.unwrap()
    };
    let interrupted = settled(again.reader()).expect("nobody will answer it here");
    assert_eq!(interrupted.stream, "again");
    assert!(interrupted.seq > call.seq);
    assert!(settled(main.reader()).is_none());
    assert_eq!(main.reader().snapshot_end(), grown);
    assert_eq!(turn(&again, "two"), "one, wait, two");
}

#[test]
fn components_may_refer_to_what_the_parent_recorded() {
    let place = Place(tempfile::tempdir().unwrap());
    let main = place.drive("main");
    turn(&main, "one");
    let log = main.stop().unwrap();
    let shared = log.replay(1).unwrap();
    let through = shared.len() as u64;
    drop(log);
    EventLog::fork(&place.at("main"), through, &place.at("again"), "again").unwrap();
    let later = turn_and_first(&place, "main", "two");
    let again = place.drive("again");
    // Recorded with this cause, or refused with an error on the ledger.
    let refer = |to: &str| {
        let events = again.subscribe();
        let draft = EventDraft::new(ce::USER_MESSAGE, &[to], json!({"text": "about that"}));
        again.inject("ui", "user", draft).unwrap();
        loop {
            match events.recv_timeout(Duration::from_secs(20)).unwrap() {
                DriverEvent::Appended(event) if event.source == "ui" => {
                    assert_eq!(event.causes, [to]);
                    return true;
                }
                DriverEvent::Appended(event) if event.event_type == ce::ERROR => {
                    assert_eq!(event.payload["code"], "core.cause_not_witnessed");
                    return false;
                }
                _ => {}
            }
        }
    };
    assert!(refer(&shared[1].id));
    assert!(!refer(&later));
}

/// Take a turn in `stream` and return the id of its message.
fn turn_and_first(place: &Place, stream: &str, text: &str) -> String {
    let driver = place.drive(stream);
    turn(&driver, text);
    let found = driver
        .reader()
        .scan_back_types(&[ce::USER_MESSAGE], |event, _| Ok(Some(event.id.clone())));
    driver.stop().unwrap();
    found.unwrap().unwrap()
}

#[test]
fn a_host_opens_branches_of_its_streams() {
    let place = Place(tempfile::tempdir().unwrap());
    let root = place.0.path().to_path_buf();
    let mut host = StreamHost::new([("chat".to_string(), template())].into())
        .with_ledger_path(move |stream| Some(root.join(format!("{stream}.ledger"))));
    host.open("main", "chat").unwrap();
    let said = |host: &mut StreamHost, stream: &str, text: &str| {
        let said = EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": text}));
        host.injector(stream, "ui").unwrap().emit("user", said);
        host.run_all().unwrap();
        let reader = host.reader(stream).unwrap();
        let reply = reader.scan_back_types(&[ce::OUTPUT_REPLY], |event, _| {
            Ok(Some(event.payload["text"].clone()))
        });
        reply.unwrap().unwrap()
    };
    assert_eq!(said(&mut host, "main", "one"), "one");
    let before = host.reader("main").unwrap().snapshot_end();
    assert_eq!(said(&mut host, "main", "two"), "one, two");
    host.fork("main", before, "again", "chat").unwrap();
    assert_eq!(said(&mut host, "again", "other"), "one, other");
    assert_eq!(said(&mut host, "main", "three"), "one, two, three");
    assert!(host.fork("main", before, "again", "chat").is_err());
    // A mistake leaves no branch behind that would be in the way later.
    assert!(host.fork("main", before, "later", "typo").is_err());
    host.fork("main", before, "later", "chat").unwrap();
    let mut in_memory = StreamHost::new([("chat".to_string(), template())].into());
    in_memory.open("main", "chat").unwrap();
    let refused = in_memory.fork("main", 1, "again", "chat").unwrap_err();
    assert!(
        refused.to_string().contains("no ledger on disk"),
        "{refused}"
    );
}

/// Asks what a tool in its own process can find in the history of its stream.
struct Searcher(Kernel);
impl Searcher {
    fn open(place: &Place, stream: &str) -> Self {
        let example = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/components/recall.py"
        );
        let driver = ComponentManifest {
            name: "driver".into(),
            version: "0".into(),
            entry: "builtin:driver".into(),
            outputs: vec![
                PortDecl::new("user", &[ce::USER_MESSAGE]),
                PortDecl::new("out", &[ce::TOOL_EXEC_STARTED]),
            ],
            ..Default::default()
        };
        let recall = ComponentManifest {
            name: "recall".into(),
            version: "0".into(),
            runtime: RuntimeKind::Process,
            entry: format!("python3 {example}"),
            bridge_features: vec!["history.read".into()],
            inputs: vec![PortDecl::new("execute", &[ce::TOOL_EXEC_STARTED])],
            outputs: vec![PortDecl::new("outcome", &[ce::TOOL_EXEC_COMPLETED])],
            tools: vec![json!({"name": "Recall"})],
            ..Default::default()
        };
        let assembly = AssemblyManifest {
            instances: ["driver", "recall"]
                .map(|name| (name.to_string(), ComponentInstance::new(name, None)))
                .into(),
            wires: vec![Wire::new("driver.out", "recall.execute")],
        };
        let registry = [driver, recall]
            .map(|part| (part.name.clone(), part))
            .into();
        let mut factories: HashMap<String, Factory> = HashMap::new();
        factories.insert("driver".into(), Box::new(|_| Box::new(Quiet)));
        let options = KernelOptions {
            stream: Some(stream.into()),
            log_file: Some(place.at(stream)),
            ..Default::default()
        };
        Self(Kernel::start(&assembly, &registry, &mut factories, options).unwrap())
    }

    fn emit(&mut self, port: &str, kind: &str, payload: serde_json::Value) {
        let draft = EventDraft::new(kind, &[], payload);
        self.0.injector("driver").emit(port, draft);
        self.0.run_until_quiescent().unwrap();
    }

    fn say(&mut self, text: &str) {
        self.emit("user", ce::USER_MESSAGE, json!({"text": text}));
    }

    /// The messages that contain this, newest first.
    fn find(&mut self, query: &str) -> Vec<String> {
        let arguments = json!({"query": query, "limit": 1000});
        let call = json!({"call": "c", "tool": "Recall", "arguments": arguments});
        self.emit("out", ce::TOOL_EXEC_STARTED, call);
        let log = self.0.log();
        let answer = log.scan_back(|event, _| {
            let answers = event.event_type == ce::TOOL_EXEC_COMPLETED;
            Ok(answers.then(|| event.payload.clone()))
        });
        let answer = answer.unwrap().unwrap();
        assert_eq!(answer["status"], "ok", "{answer}");
        let found = answer["result"].as_array().unwrap().iter();
        found
            .map(|hit| hit["text"].as_str().unwrap().into())
            .collect()
    }
}

#[test]
fn a_component_in_its_own_process_reads_the_history_of_its_branch() {
    let place = Place(tempfile::tempdir().unwrap());
    let mut main = Searcher::open(&place, "main");
    // More than one page of it is shared.
    for number in 0..70 {
        main.say(&format!("shared {number}"));
    }
    let through = main.0.log().len() as u64;
    let mut wanted: Vec<String> = (0..70)
        .rev()
        .map(|number| format!("shared {number}"))
        .collect();
    for name in ["a", "b"] {
        EventLog::fork(&place.at("main"), through, &place.at(name), name).unwrap();
    }
    main.say("later in main");
    let mut a = Searcher::open(&place, "a");
    let mut b = Searcher::open(&place, "b");
    a.say("later in a");
    b.say("later in b");
    for (name, branch) in [("a", &mut a), ("b", &mut b), ("main", &mut main)] {
        assert_eq!(branch.find("later"), [format!("later in {name}")]);
        assert_eq!(branch.find("shared"), wanted);
    }
    // The same for a branch of a branch, and after opening it again.
    a.0.shutdown();
    let end = EventLog::open(vec![], "a", Some(place.at("a")))
        .unwrap()
        .len() as u64;
    EventLog::fork(&place.at("a"), end, &place.at("deeper"), "deeper").unwrap();
    wanted.insert(0, "later in a".into());
    for _ in 0..2 {
        let mut deeper = Searcher::open(&place, "deeper");
        assert_eq!(deeper.find("later"), ["later in a"]);
        assert_eq!(deeper.find(""), wanted);
        deeper.0.shutdown();
    }
}

#[test]
fn the_index_names_a_branch_after_the_whole_conversation() {
    use lattice_core::unstable::ledgers;
    let place = Place(tempfile::tempdir().unwrap());
    let main = place.drive("main");
    turn(&main, "one");
    let first = main.reader().snapshot_end();
    turn(&main, "two");
    EventLog::fork(&place.at("main"), first, &place.at("again"), "again").unwrap();
    let again = place.drive("again");
    turn(&again, "other");
    let second = again.reader().snapshot_end();
    turn(&again, "more");
    EventLog::fork(&place.at("again"), second, &place.at("third"), "third").unwrap();
    let third = place.drive("third");
    for (driver, stream, turns) in [
        (&main, "main", 2),
        (&again, "again", 3),
        (&third, "third", 2),
    ] {
        let path = place.at(stream);
        let entry = ledgers::summarize(&path).unwrap();
        assert_eq!(entry["stream"], stream);
        assert_eq!(entry["title"], "one");
        assert_eq!(entry["turns"], turns);
        assert_eq!(entry["events"], driver.reader().snapshot_end());
        // And the model is told where the shared events are.
        let note = ledgers::reading_note(&path);
        let holds = |from: u64, through: u64, stream: &str| {
            let there = place.at(stream).canonicalize().unwrap();
            note.contains(&format!(
                "seq {from} to {through} are in {}",
                there.display()
            ))
        };
        assert_eq!(note.contains("branches from another one"), stream != "main");
        assert_eq!(holds(1, first, "main"), stream != "main", "{note}");
        assert_eq!(
            holds(first + 1, second, "again"),
            stream == "third",
            "{note}"
        );
        // At the end of a session it is read in another way.
        for _ in 0..2 {
            let read = ledgers::summarize_reader(&path, &driver.reader()).unwrap();
            assert_eq!(read.as_ref(), Some(&entry));
        }
    }
}

#[test]
fn a_branch_is_found_in_the_project_of_the_other_conversation_before_it_is_opened() {
    use lattice_core::unstable::ledgers;
    let home = tempfile::tempdir().unwrap();
    let directory = ledgers::dir(home.path());
    std::fs::create_dir_all(&directory).unwrap();
    let (first, second) = (directory.join("1.ledger"), directory.join("2.ledger"));
    let types = ce::core_event_decls();
    let mut log = EventLog::open(types, "first", Some(first.clone())).unwrap();
    let opened = json!({"lattice": "0", "started": "now", "instances": {}, "cwd": "/project"});
    let opened = EventDraft::new(ce::STREAM_OPENED, &[], opened);
    log.append(opened, "core").unwrap();
    EventLog::fork(&first, 1, &second, "second").unwrap();
    assert_eq!(ledgers::all(home.path()), [second.clone(), first]);
    let latest = |place: &str| ledgers::latest_here(home.path(), place.as_ref());
    assert_eq!(latest("/project"), Some(second));
    assert_eq!(latest("/elsewhere"), None);
}
