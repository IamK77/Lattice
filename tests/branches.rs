//! A conversation that branches from another one, in the standard assembly: what
//! it does not take along, and what the model is told about that.
#![cfg(unix)]

#[path = "common/own_home.rs"]
mod own_home;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use lattice::components::context_gate::MODEL_CHANNEL;
use lattice::components::{operation_policy, trust_policy};
use lattice::contracts::document::DocRef;
use lattice::preset::{self, PresetConfig};
use lattice::{core_events as ce, EventEnvelope, EventLog, Kernel, KernelOptions, Session};
use serde_json::{json, Value};

const LONG: u64 = 3_600_000;

fn open(ledger: &Path, script: Value) -> Session {
    std::env::set_var("LATTICE_SCRIPTED", "1");
    start(PresetConfig::from_env(), ledger, script)
}

fn start(mut cfg: PresetConfig, ledger: &Path, script: Value) -> Session {
    cfg.scripted = Some(json!({ "script": script }));
    let ledger = ledger.to_path_buf();
    Session::spawn("ui", move |render| {
        let (registry, mut factories, mut assembly) = preset::standard(&cfg).unwrap();
        // As for a model that is not scripted, so that it minds the cache
        let gate = assembly.instances.get_mut("ctx").unwrap();
        gate.config.as_mut().unwrap()["profile"] = preset::model_profile(&cfg).unwrap();
        let options = KernelOptions {
            stream: EventLog::stream_of(&ledger).or(Some("first".into())),
            log_file: Some(ledger),
            ..Default::default()
        };
        let mut kernel = Kernel::start(&assembly, &registry, &mut factories, options)?;
        lattice::session::settle_dials(&kernel, &cfg).unwrap();
        kernel.subscribe_log(move |event| {
            let _ = render.send(lattice::RenderEvent::Appended(Box::new(event.clone())));
        });
        Ok(kernel)
    })
    .unwrap()
}

fn all(session: &Session) -> Vec<EventEnvelope> {
    session.log_reader().replay(1).unwrap()
}

/// Wait for something on the ledger. Every question on the way is answered with
/// "for this conversation".
fn until(session: &Session, what: &str, mut done: impl FnMut(&[EventEnvelope]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut answered = std::collections::HashSet::new();
    loop {
        let events = all(session);
        if done(&events) {
            return;
        }
        let own = events
            .iter()
            .rev()
            .take_while(|event| event.stream == session.log_reader().stream());
        let asked: Vec<String> = own
            .filter(|event| {
                [
                    operation_policy::AUTH_REQUESTED,
                    trust_policy::AUTH_REQUESTED,
                ]
                .contains(&event.event_type.as_str())
            })
            .map(|event| event.id.clone())
            .collect();
        for question in asked {
            if answered.insert(question.clone()) {
                session.authorize_flow(question).unwrap();
            }
        }
        assert!(Instant::now() < deadline, "waited in vain for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn count(events: &[EventEnvelope], kind: &str) -> usize {
    events.iter().filter(|e| e.event_type == kind).count()
}

fn say(session: &Session, text: &str) {
    let turns = count(&all(session), ce::TURN_COMPLETED);
    session.send_text(text);
    until(session, "the end of a turn", |events| {
        count(events, ce::TURN_COMPLETED) > turns
    });
}

fn call(id: &str, tool: &str, arguments: Value) -> Value {
    json!({"id": id, "tool": tool, "arguments": arguments})
}

fn text(text: &str) -> Value {
    json!({"status": "ok", "text": text})
}

/// The notes about what stays behind, by the source they name.
fn notes(events: &[EventEnvelope], stream: &str) -> Vec<String> {
    let mut notes: Vec<String> = events
        .iter()
        .filter(|e| e.event_type == ce::WAKE && e.stream == stream)
        .map(|e| {
            assert_eq!(e.payload["quiet"], true, "{}", e.payload);
            assert_eq!(e.causes.len(), 1);
            let source = e.payload["source"].as_str().unwrap();
            source.split(':').next().unwrap().to_string()
        })
        .collect();
    notes.sort();
    notes
}

struct Place(tempfile::TempDir);
impl Place {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn at(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
}

/// A conversation with a grant, a timer, a watch, a command and an expert, all
/// of them still there. Where the turn that started them ended, and the session.
fn busy(place: &Place) -> (Session, u64) {
    let watched = place.at("watched");
    std::fs::create_dir(&watched).unwrap();
    // It ends with the test, whatever happens to this process.
    let command = format!("while [ -d '{}' ]; do sleep 0.05; done", watched.display());
    let script = json!([
        {"status": "ok", "toolCalls": [
            call("run", "Run", json!({"command": command, "background": true})),
            // Only one that was started again fires within the hour.
            call("tick", "Schedule",
                json!({"delay_ms": LONG, "interval_ms": 50, "max_fires": 1000, "note": "tick"})),
            call("look", "Watch", json!({"path": watched})),
            call("ask", "AskExpert", json!({"expert": "explorer", "prompt": "look around", "background": true})),
        ]},
        text("all set"),
        text("later"),
        text("later still"),
    ]);
    let session = open(&place.at("first.ledger"), script);
    say(&session, "set up");
    let events = all(&session);
    assert_eq!(
        events
            .iter()
            .filter(|e| { e.event_type == ce::TOOL_EXEC_COMPLETED && e.payload["status"] == "ok" })
            .count(),
        4,
        "{events:#?}"
    );
    assert!(!session.flow_grants().unwrap().grants.is_empty());
    let through = session.log_reader().snapshot_end();
    (session, through)
}

#[test]
fn a_branch_starts_without_what_the_first_conversation_has_running_or_allowed() {
    if own_home::ran_in_own_home() {
        return;
    }
    let place = Place::new();
    let (first, through) = busy(&place);
    say(&first, "later in the first");
    let (from, to) = (place.at("first.ledger"), place.at("second.ledger"));
    EventLog::fork(&from, through, &to, "second").unwrap();
    let before = all(&first);

    let again = json!({"status": "ok", "toolCalls": [
        call("again", "Run", json!({"command": "true"}))]});
    let second = open(&to, json!([again, text("done")]));
    std::fs::write(place.at("watched").join("new"), "x").unwrap();
    std::thread::sleep(Duration::from_millis(700));
    let events = all(&second);
    let own = &events[through as usize..];
    assert!(own.iter().all(|e| e.stream == "second"));
    assert_eq!(
        count(own, ce::MODEL_CALL_STARTED),
        0,
        "a turn began by itself"
    );
    let left = ["background", "expert", "timer", "watch"];
    assert_eq!(notes(own, "second"), left);
    assert!(second.flow_grants().unwrap().grants.is_empty());

    // The same kind of command is asked about again.
    let asked = |events: &[EventEnvelope]| count(events, operation_policy::AUTH_REQUESTED);
    let questions = asked(&all(&second));
    say(&second, "go on");
    let events = all(&second);
    assert!(asked(&events) > questions, "a grant was taken along");
    // The model is shown the shared part, the notes and the new message.
    let mut requests = events[through as usize..].iter();
    let request = requests
        .find(|e| e.event_type == ce::MODEL_CALL_STARTED && e.source == "ctx")
        .unwrap();
    let parts = request.payload["input"]["parts"].as_array().unwrap();
    let shown: Vec<&EventEnvelope> = parts
        .iter()
        .filter_map(|part| events.iter().find(|e| part["event"] == e.id.as_str()))
        .collect();
    assert_eq!(shown.len(), parts.len());
    let messages = shown.iter().filter(|e| e.event_type == ce::USER_MESSAGE);
    let messages: Vec<&Value> = messages.map(|e| &e.payload["text"]).collect();
    assert_eq!(messages, ["set up", "go on"]);
    assert_eq!(
        shown
            .iter()
            .filter(|e| e.stream == "second" && e.event_type == ce::WAKE)
            .count(),
        4
    );

    // Nothing of it comes back later, and what the branch allowed itself holds.
    let granted = second.flow_grants().unwrap();
    assert!(!granted.grants.is_empty());
    second.shutdown();
    let second = open(&to, json!([]));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(notes(&all(&second), "second"), left);
    assert_eq!(second.flow_grants().unwrap(), granted);
    second.shutdown();

    // The first conversation has noticed nothing.
    let text = |events: &[EventEnvelope]| serde_json::to_string(events).unwrap();
    assert_eq!(text(&all(&first)[..before.len()]), text(&before));
    assert!(!first.flow_grants().unwrap().grants.is_empty());
    first.shutdown();
}

#[test]
fn a_grant_that_was_taken_back_later_is_not_there_in_a_branch_from_before() {
    if own_home::ran_in_own_home() {
        return;
    }
    let place = Place::new();
    let run =
        |id| json!({"status": "ok", "toolCalls": [call(id, "Run", json!({"command": "true"}))]});
    let first = open(&place.at("first.ledger"), json!([run("a"), text("ok")]));
    say(&first, "one");
    let through = first.log_reader().snapshot_end();
    let grants = first.flow_grants().unwrap().grants;
    for grant in grants.keys() {
        first.revoke_grant(grant.as_str()).unwrap();
    }
    until(&first, "the revocation", |_| {
        first.flow_grants().unwrap().grants.is_empty()
    });
    first.shutdown();
    let (from, to) = (place.at("first.ledger"), place.at("second.ledger"));
    EventLog::fork(&from, through, &to, "second").unwrap();
    // A branch of a branch does not take them from further up either.
    let second = open(&to, json!([]));
    assert!(second.flow_grants().unwrap().grants.is_empty());
    second.shutdown();
    let third = place.at("third.ledger");
    EventLog::fork(&to, through, &third, "third").unwrap();
    let third = open(&third, json!([]));
    assert!(third.flow_grants().unwrap().grants.is_empty());
    third.shutdown();
}

#[test]
fn what_ended_before_the_branch_point_is_not_mentioned() {
    if own_home::ran_in_own_home() {
        return;
    }
    let place = Place::new();
    let script = json!([
        {"status": "ok", "toolCalls": [
            call("tick", "Schedule", json!({"delay_ms": LONG, "interval_ms": 50}))]},
        text("set"),
        {"status": "ok", "toolCalls": [call("stop", "Unschedule", json!({"timer": 1}))]},
        text("stopped"),
    ]);
    let first = open(&place.at("first.ledger"), script);
    say(&first, "one");
    say(&first, "two");
    let through = first.log_reader().snapshot_end();
    first.shutdown();
    let (from, to) = (place.at("first.ledger"), place.at("second.ledger"));
    EventLog::fork(&from, through, &to, "second").unwrap();
    let second = open(&to, json!([]));
    assert!(notes(&all(&second), "second").is_empty());
    second.shutdown();
}

/// While the provider's cache is warm, the prompt stays as it was. The cache of
/// another model is no reason for that.
#[test]
fn the_prompt_names_the_model_that_runs_and_is_otherwise_kept_for_the_cache() {
    if own_home::ran_in_own_home() {
        return;
    }
    let place = Place::new();
    let usage = json!({"prompt_tokens": 1000, "prompt_cache_hit_tokens": 500});
    let answer = json!({"status": "ok", "text": "done", "usage": usage});
    let on = |model: &str, ledger: &Path| {
        std::env::set_var("LATTICE_SCRIPTED", "1");
        let mut cfg = PresetConfig::from_env();
        cfg.model = model.into();
        cfg.system = "You are {model}.".into();
        let session = start(cfg, ledger, json!([answer]));
        say(&session, "go on");
        let reader = session.log_reader();
        let request = reader.scan_back_types(&[ce::MODEL_CALL_STARTED], |event, _| {
            Ok((event.source == "ctx").then(|| event.payload["system"].clone()))
        });
        let system = DocRef::of(&request.unwrap().unwrap()).unwrap();
        let system = std::fs::read_to_string(reader.shelves().unwrap().find(&system)).unwrap();
        assert!(system.contains(&format!("You are {model}.")), "{system}");
        let events = all(&session);
        let dialed = |e: &&EventEnvelope| e.payload["channel"] == MODEL_CHANNEL;
        let dialed = events.iter().filter(dialed).count();
        let end = session.log_reader().snapshot_end();
        session.shutdown();
        (system, dialed, end)
    };
    let first = place.at("first.ledger");
    let (system, dialed, through) = on("model-a", &first);
    assert_eq!(dialed, 0);
    let branch = |name: &str| {
        let ledger = place.at(name);
        EventLog::fork(&first, through, &ledger, name).unwrap();
        ledger
    };
    // The same prompt to the letter, although it names the other ledger.
    let (kept, dialed, _) = on("model-a", &branch("same.ledger"));
    assert_eq!((kept, dialed), (system, 0));
    let other = branch("other.ledger");
    assert_eq!(on("model-b", &other).1, 1);
    // Now there is one on record, and only the newest one counts.
    assert_eq!(on("model-b", &other).1, 1);
    assert_eq!(on("model-a", &other).1, 2);
    assert_eq!(on("model-a", &other).1, 2);
}
