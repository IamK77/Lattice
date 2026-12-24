//! When experts start, how the conversation waits for them, and how they come
//! back.

#[path = "common/expert_chat.rs"]
mod expert_chat;
#[path = "common/own_home.rs"]
mod own_home;

use std::time::{Duration, Instant};

use lattice::components::{operation_policy as op, shell_tools, subagent};
use lattice::{core_events as ce, EventDraft, EventEnvelope, Kernel, KernelOptions};
use serde_json::{json, Value};

use expert_chat::*;

fn own(id: &str, command: &str) -> Value {
    json!({"id":id,"tool":"Run","arguments":{"command":command}})
}

fn starts(chat: &Chat, call: &str) -> Vec<String> {
    let started = chat.all(|e| e.event_type == ce::TOOL_EXEC_STARTED && e.payload["call"] == call);
    started.into_iter().map(|e| e.id).collect()
}

fn endings(chat: &Chat, call: &str) -> Vec<EventEnvelope> {
    let starts = starts(chat, call);
    chat.all(|e| starts.iter().any(|id| ce::ends_call(e, id)))
}

/// Ask for this call to go on in the background, as the terminal does.
fn move_away(chat: &Chat, call: &str) {
    let request = chat.until("request", |e| {
        e.event_type == subagent::STREAM_REQUESTED && e.payload["call"] == call
    });
    chat.session()
        .move_to_background(&request.causes[0])
        .unwrap();
}

fn turns(chat: &Chat) -> usize {
    chat.all(|e| e.event_type == ce::TURN_COMPLETED).len()
}

fn until_turns(chat: &Chat, n: usize) {
    let deadline = Instant::now() + Duration::from_secs(40);
    while turns(chat) < n {
        assert!(Instant::now() < deadline, "{} turns, not {n}", turns(chat));
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn an_expert_starts_and_can_be_cancelled_while_the_conversation_runs_a_command() {
    isolated!();
    let chat = chat(limits());
    chat.permission();
    let cancel = json!({"id":"stop","tool":"CancelExpert","arguments":{"job":1,"reason":"enough"}});
    chat.send(&[
        own("own", WAIT),
        expert("slow", "echo one\nthink", true),
        expert("quick", "nothing", false),
        cancel,
    ]);
    chat.until("command", |e| e.event_type == shell_tools::COMMAND_STARTED);
    assert_eq!(chat.outcome("quick")["result"]["text"], "all done");
    assert_eq!(chat.outcome("stop")["result"]["cancellation"], "requested");
    assert_eq!(chat.wake(1)["interrupted"], "cancelled");
    assert!(endings(&chat, "own").is_empty(), "it still runs");
    let began = chat.until("beginning", |e| {
        e.event_type == subagent::STREAM_BEGAN && e.payload["job"] == 2
    });
    let ledger = began.payload["ledger"].as_str().unwrap();
    assert!(ledger.ends_with("main-sub-2.jsonl"), "{ledger}");
}

#[test]
fn a_call_waits_for_its_expert_unless_it_says_otherwise() {
    isolated!();
    let chat = chat(limits());
    let mut call = expert("a", "nothing", false);
    let arguments = call["arguments"].as_object_mut().unwrap();
    arguments.remove("background");
    chat.send(&[call]);
    assert_eq!(chat.outcome("a")["result"]["text"], "all done");
    chat.send(&[expert("b", "nothing", true)]);
    let receipt = json!({"job": 2, "background": true});
    assert_eq!(chat.outcome("b")["result"], receipt);
    assert_eq!(chat.wake(2)["text"], "all done");
}

#[test]
fn a_call_that_is_moved_to_the_background_has_one_ending_and_a_later_answer() {
    isolated!();
    let chat = chat(limits());
    chat.permission();
    chat.send(&[expert("a", WAIT, false)]);
    chat.until_began(1);
    move_away(&chat, "a");
    let receipt = chat.outcome("a");
    assert_eq!(receipt["status"], "ok");
    assert_eq!(receipt["result"]["job"], 1);
    assert_eq!(receipt["result"]["background"], true);
    assert!(receipt["result"]["movedBy"].is_string());
    until_turns(&chat, 1);
    move_away(&chat, "a"); // once is enough
    chat.session().interrupt(); // and it is not for the background
    std::fs::write(chat.root.join("go"), "").unwrap();
    assert_eq!(chat.wake(1)["text"], "all done");
    assert_eq!(endings(&chat, "a").len(), 1);
    let moved = chat.all(|e| e.event_type == subagent::STREAM_MOVED);
    assert_eq!(moved.len(), 1);
}

/// `Esc` may come before the receipt of the move is recorded.
#[test]
fn a_card_stays_and_can_be_answered_after_the_move_and_esc() {
    isolated!();
    let chat = chat(limits());
    chat.send(&[expert("a", "echo one", false)]);
    let question = chat.until("question", |e| e.event_type == op::AUTH_REQUESTED);
    move_away(&chat, "a");
    chat.session().interrupt();
    assert_eq!(chat.outcome("a")["result"]["background"], true);
    until_turns(&chat, 1);
    // Something after it, so that the interruption has been dealt with.
    chat.session().set_effort(json!("low"));
    chat.until("effort", |e| e.payload["value"] == "low");
    assert!(chat.all(|e| e.event_type == op::DECISION).is_empty());
    chat.session().authorize_once(&question.id).unwrap();
    assert_eq!(chat.wake(1)["text"], "all done");
    let decided = chat.until("decision", |e| e.event_type == op::DECISION);
    assert_eq!(decided.payload["verdict"], "granted");
}

#[test]
fn an_expert_that_waits_for_room_can_be_moved_too() {
    isolated!();
    let chat = chat(expert_chat::Limits {
        at_once: 1,
        ..limits()
    });
    chat.permission();
    chat.send(&[expert("a", WAIT, true), expert("b", "nothing", false)]);
    chat.until_began(1);
    move_away(&chat, "b");
    assert_eq!(chat.outcome("b")["result"]["background"], true);
    assert!(!chat.began(2));
    std::fs::write(chat.root.join("go"), "").unwrap();
    assert_eq!(chat.wake(2)["text"], "all done");
}

/// Whichever comes first, there is one ending, and it says which it was.
#[test]
fn a_move_that_comes_as_the_expert_is_done_leaves_one_ending() {
    isolated!();
    let chat = chat(limits());
    for job in 1..=12 {
        let id = format!("call-{job}");
        chat.send(&[expert(&id, "nothing", false)]);
        // From before the expert is done until after its answer is recorded
        let done = chat.root.join(format!("main-sub-{job}.jsonl"));
        let deadline = Instant::now() + Duration::from_secs(40);
        while job > 3
            && !std::fs::read_to_string(&done).is_ok_and(|it| it.contains("turn_completed"))
        {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        if job > 9 {
            chat.outcome(&id);
        } else if job > 3 {
            std::thread::sleep(Duration::from_millis((job - 3) * 2));
        }
        move_away(&chat, &id);
        let result = chat.outcome(&id)["result"].clone();
        if result["background"] == true {
            assert!(job <= 9);
            assert_eq!(chat.wake(job)["text"], "all done");
        } else {
            assert_eq!(result["text"], "all done");
        }
        assert_eq!(endings(&chat, &id).len(), 1);
        let source = format!("expert:{job}");
        let woken = chat.all(|e| e.event_type == ce::WAKE && e.payload["source"] == source);
        assert_eq!(woken.len(), usize::from(result["background"] == true));
    }
}

#[test]
fn experts_that_are_done_together_come_back_in_one_turn() {
    isolated!();
    let chat = chat(expert_chat::Limits {
        together: Duration::from_secs(30),
        ..limits()
    });
    chat.permission();
    let sent: Vec<_> = ["a", "b", "c"].map(|id| expert(id, WAIT, true)).into();
    chat.send(&sent);
    until_turns(&chat, 1);
    for job in 1..=3 {
        chat.until_began(job);
    }
    std::fs::write(chat.root.join("go"), "").unwrap();
    for job in 1..=3 {
        assert_eq!(chat.wake(job)["text"], "all done");
    }
    until_turns(&chat, 2);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(turns(&chat), 2, "one turn for the three of them");
    let quiet = chat.all(|e| e.event_type == ce::WAKE && e.payload["quiet"] == true);
    assert_eq!(quiet.len(), 2);
    // All three are in what the model was asked last.
    let asked = chat.all(|e| e.event_type == ce::MODEL_CALL_STARTED);
    let parts = asked.last().unwrap().payload["input"]["parts"].to_string();
    for wake in chat.all(|e| e.event_type == ce::WAKE) {
        assert!(parts.contains(&wake.id), "{} is missing", wake.payload);
    }
}

#[test]
fn an_answer_does_not_wait_long_for_the_others() {
    isolated!();
    let chat = chat(limits());
    chat.permission();
    chat.send(&[expert("a", "nothing", true), expert("b", WAIT, true)]);
    assert_eq!(chat.wake(1)["text"], "all done");
    chat.until_began(2);
    until_turns(&chat, 2);
    std::fs::write(chat.root.join("go"), "").unwrap();
    assert_eq!(chat.wake(2)["text"], "all done");
}

#[test]
fn an_answer_that_is_held_back_is_not_lost_when_the_conversation_closes() {
    isolated!();
    let mut chat = chat(expert_chat::Limits {
        together: Duration::from_secs(60),
        ..limits()
    });
    chat.permission();
    chat.send(&[expert("a", "nothing", true), expert("b", WAIT, true)]);
    chat.until_began(2);
    let own = chat.root.join("main-sub-1.jsonl");
    let deadline = Instant::now() + Duration::from_secs(40);
    while !std::fs::read_to_string(&own)
        .unwrap_or_default()
        .contains("turn_completed")
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    // It has answered, and now its stream closes. Its report is held back then.
    std::thread::sleep(Duration::from_millis(1500));
    assert!(chat.all(|e| e.event_type == ce::WAKE).is_empty());
    chat.session.take().unwrap().shutdown();
    let woken = chat.all(|e| e.event_type == ce::WAKE);
    let texts: Vec<_> = woken
        .iter()
        .map(|e| e.payload["body"]["text"].clone())
        .collect();
    assert_eq!(woken.len(), 2, "{texts:?}");
    assert!(texts.contains(&json!("all done")), "{texts:?}");
}

/// The recipe is code of the host, so a panic there is one of the host.
#[test]
fn when_the_host_fails_every_call_ends_and_the_conversation_goes_on() {
    isolated!();
    let chat = chat(expert_chat::Limits {
        at_once: 3,
        ..limits()
    });
    chat.permission();
    let mut fatal = expert("fatal", "nothing", false);
    fatal["arguments"]["expert"] = json!("researcher");
    std::fs::write("researchers-break-the-host", "").unwrap();
    chat.send(&[expert("runs", WAIT, false), expert("back", WAIT, true)]);
    chat.until_began(2);
    chat.session().interrupt();
    chat.outcome("runs");
    until_turns(&chat, 1);
    chat.send(&[
        expert("again", WAIT, false),
        fatal,
        expert("late", "nothing", true),
    ]);
    for call in ["fatal", "again"] {
        let error = chat.outcome(call)["error"].clone();
        assert_eq!(error["code"], "expert.host_failed", "{call}");
    }
    assert_eq!(chat.wake(2)["error"]["code"], "expert.host_failed");
    assert_eq!(chat.wake(5)["error"]["code"], "expert.host_failed");
    until_turns(&chat, 2);
    let cancel = json!({"id":"stop","tool":"CancelExpert","arguments":{"job":2,"reason":"enough"}});
    chat.send(&[
        expert("after", "nothing", false),
        cancel,
        own("own", "echo fine"),
    ]);
    let after = chat.outcome("after");
    assert_eq!(after["error"]["code"], "expert.host_failed");
    assert_eq!(chat.outcome("stop")["error"]["code"], "expert.not_running");
    assert_eq!(chat.outcome("own")["status"], "ok");
    for call in ["runs", "again", "fatal", "after"] {
        assert_eq!(endings(&chat, call).len(), 1, "{call}");
    }
}

/// A program that was killed leaves no word about what an expert did.
#[test]
fn after_a_crash_the_model_is_told_where_the_record_is() {
    isolated!();
    let chat = chat(expert_chat::Limits {
        at_once: 3,
        ..limits()
    });
    chat.permission();
    chat.send(&[expert("a", WAIT, false), expert("b", WAIT, true)]);
    chat.until_began(2);
    move_away(&chat, "a");
    chat.outcome("a");
    until_turns(&chat, 1);
    chat.send(&[expert("c", WAIT, false), expert("d", "nothing", true)]);
    chat.until("beginning", |e| {
        e.event_type == subagent::STREAM_BEGAN && e.payload["job"] == 3
    });
    chat.until("request", |e| {
        e.event_type == subagent::STREAM_REQUESTED && e.payload["job"] == 4
    });
    std::fs::copy("main.jsonl", "copy.jsonl").unwrap();
    std::env::set_var("LATTICE_SCRIPTED", "1");
    let cfg = lattice::preset::PresetConfig::from_env();
    let (registry, mut factories, assembly) = lattice::preset::standard(&cfg).unwrap();
    let options = KernelOptions {
        stream: Some("main".into()),
        log_file: Some("copy.jsonl".into()),
        ..KernelOptions::default()
    };
    let mut kernel = Kernel::start(&assembly, &registry, &mut factories, options).unwrap();
    let text = json!({"text":"go on"});
    let ui = kernel.injector("ui");
    ui.emit("user", EventDraft::new(ce::USER_MESSAGE, &[], text));
    kernel.run_until_quiescent().unwrap();
    let events = kernel.log().replay(1).unwrap();
    kernel.shutdown();
    for (job, record) in [(1, true), (2, true), (3, true), (4, false)] {
        let source = format!("expert:{job}");
        let mut woken = events
            .iter()
            .filter(|e| e.event_type == ce::WAKE && e.payload["source"] == source);
        let wake = &woken.next().expect("something is said about it").payload;
        assert!(woken.next().is_none());
        // The third was waited for, and its call has an ending of its own.
        assert_eq!(wake["quiet"] == true, job == 3);
        let body = &wake["body"];
        assert_eq!(body["interrupted"], "restart");
        let ledger = body["ledger"].as_str().unwrap_or_default();
        assert_eq!(ledger.ends_with(&format!("main-sub-{job}.jsonl")), record);
        let note = body["note"].as_str().unwrap();
        assert_eq!(note.contains("some or all of its work"), record, "{note}");
    }
    // Whichever copy of the request it names
    let copies: Vec<_> = events
        .iter()
        .filter(|e| e.event_type == ce::TOOL_EXEC_STARTED && e.payload["call"] == "c")
        .collect();
    let ends = |e: &EventEnvelope| copies.iter().any(|copy| ce::ends_call(e, &copy.id));
    assert_eq!(events.iter().filter(|e| ends(e)).count(), 1);
}

/// The branch begins in the middle of a turn, so the kernel ends a call there.
/// That is no reason to say anything about an expert that was done.
#[test]
fn a_branch_says_nothing_about_an_expert_that_had_answered() {
    isolated!();
    let first = std::path::Path::new("first.ledger");
    let mut log =
        lattice::EventLog::open_segmented(declared(), "first", first.into(), 1 << 20).unwrap();
    let mut add = |kind: &str, source: &str, causes: &[&str], payload: Value| {
        let draft = EventDraft::new(kind, causes, payload);
        log.append(draft, source).unwrap().id
    };
    let opened =
        json!({"lattice":"0","started":"2026-12-24T00:00:00.000Z","instances":{},"wires":[]});
    add(ce::STREAM_OPENED, "core", &[], opened);
    let asked = json!({"call":"a","tool":"AskExpert","arguments":{}});
    let sent = add(ce::TOOL_EXEC_STARTED, "loop", &[], asked);
    let request = json!({"job":1,"expert":"worker","prompt":"x","background":false,"call":"a"});
    add(subagent::STREAM_REQUESTED, "subagent", &[&sent], request);
    let began = json!({"job":1,"stream":"first-sub-1","ledger":"first-sub-1.ledger"});
    add(subagent::STREAM_BEGAN, "subagent", &[&sent], began);
    let answer = json!({"call":"a","status":"ok","result":{"job":1,"text":"all done"}});
    add(ce::TOOL_EXEC_COMPLETED, "subagent", &[&sent], answer);
    let open = json!({"call":"b","tool":"Run","arguments":{"command":"true"}});
    add(ce::TOOL_EXEC_STARTED, "loop", &[], open);
    let through = log.reader().snapshot_end();
    drop(log);
    let branch = std::path::Path::new("branch.ledger");
    lattice::EventLog::fork(first, through, branch, "branch").unwrap();
    std::env::set_var("LATTICE_SCRIPTED", "1");
    let cfg = lattice::preset::PresetConfig::from_env();
    let (registry, mut factories, assembly) = lattice::preset::standard(&cfg).unwrap();
    let options = KernelOptions {
        stream: Some("branch".into()),
        log_file: Some(branch.into()),
        ..KernelOptions::default()
    };
    let mut kernel = Kernel::start(&assembly, &registry, &mut factories, options).unwrap();
    kernel.run_until_quiescent().unwrap();
    let events = kernel.log().replay(1).unwrap();
    kernel.shutdown();
    let of = |kind: &str| events.iter().filter(|e| e.event_type == kind).count();
    assert_eq!(of(ce::INTERRUPTED), 1, "the open call was ended");
    assert_eq!(of(ce::WAKE), 0);
}

fn declared() -> Vec<lattice::EventTypeDecl> {
    let mut declared = ce::core_event_decls();
    declared.extend(subagent::manifest().events);
    declared
}

/// However the conversation ends, the thread that runs experts ends with it.
#[test]
fn the_host_ends_with_the_conversation() {
    isolated!();
    std::env::set_var("LATTICE_SCRIPTED", "1");
    let cfg = lattice::preset::PresetConfig::from_env();
    let (registry, mut factories, assembly) = lattice::preset::standard(&cfg).unwrap();
    let options = KernelOptions::default();
    let mut kernel = Kernel::start(&assembly, &registry, &mut factories, options).unwrap();
    let alive = std::sync::Arc::new(());
    let held = alive.clone();
    let recipe: lattice::subagent_host::Recipe = Box::new(move |_, _| {
        let _held = &held;
        Err("not in this test".into())
    });
    let service = lattice::subagent_host::Service::start(
        &mut kernel,
        move || lattice::subagent_host::SubagentHost::new().with_recipe(Some(recipe)),
        || lattice::StreamHost::new(Default::default()),
    );
    assert_eq!(std::sync::Arc::strong_count(&alive), 2);
    drop(service);
    assert_eq!(std::sync::Arc::strong_count(&alive), 1, "the host is gone");
    kernel.shutdown();
}
