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
