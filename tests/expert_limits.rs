//! The model that an expert is sent with, and what it may take.

#[path = "common/expert_chat.rs"]
mod expert_chat;
#[path = "common/own_home.rs"]
mod own_home;

use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use lattice::components::operation_policy as op;
use lattice::preset::{self, PresetConfig, EXPERTS};
use lattice::{
    core_events as ce, Component, Ctx, EventDraft, EventEnvelope, Kernel, KernelOptions,
};
use serde_json::{json, Value};

use expert_chat::*;

// Whether an expert can be asked, in the middle of its work, to answer with
// what it has: a message first, and then an interruption.

/// Answers with a tool call or slowly, until it is told that time is up.
struct Busy {
    slow: bool,
    began: mpsc::Sender<()>,
}

impl Component for Busy {
    fn handle(&mut self, port: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        if port != "request" {
            return;
        }
        let parts = event.payload["input"]["parts"].as_array().unwrap().clone();
        let told = parts.iter().any(|part| {
            let id = part["event"].as_str().unwrap_or_default();
            let shown = ctx.log().get(id).unwrap();
            shown.is_some_and(|e| e.payload["text"] == "time is up")
        });
        let answer = if told {
            json!({"status":"ok","text":"what I have"})
        } else if self.slow {
            self.began.send(()).unwrap();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(ctx.cancellation().cancelled());
            json!({"status":"cancelled"})
        } else {
            json!({"status":"ok","toolCalls":[{"id":"long","tool":"Run",
                "arguments":{"command":"sleep 60"}}]})
        };
        ctx.emit(
            "result",
            EventDraft::new(ce::MODEL_CALL_COMPLETED, &[&event.id], answer),
        );
    }
}

fn asked_to_answer(slow: bool) -> Vec<EventEnvelope> {
    std::env::set_var("LATTICE_SCRIPTED", "1");
    let cfg = PresetConfig::from_env();
    let worker = EXPERTS.iter().find(|e| e.name == "worker").unwrap();
    let (registry, mut factories, mut assembly) = preset::expert_assembly(&cfg, worker).unwrap();
    assembly.instances.get_mut("operations").unwrap().config =
        Some(json!({"stance":"ask","rules":[{"pattern":["sleep"],"decision":"allow"}]}));
    let (began, begun) = mpsc::channel();
    let model = began.clone();
    let build = move |_: Option<&Value>| -> Box<dyn Component> {
        Box::new(Busy {
            slow,
            began: model.clone(),
        })
    };
    factories.insert("scripted-model".into(), Box::new(build));
    let mut kernel = Kernel::start(
        &assembly,
        &registry,
        &mut factories,
        KernelOptions::default(),
    )
    .unwrap();
    kernel.subscribe_log(move |event| {
        if event.event_type == lattice::components::shell_tools::COMMAND_STARTED {
            let _ = began.send(());
        }
    });
    let ui = kernel.injector("ui");
    let say = |text: &str| EventDraft::new(ce::USER_MESSAGE, &[], json!({ "text": text }));
    ui.emit("user", say("work"));
    let host = std::thread::spawn(move || {
        begun.recv_timeout(Duration::from_secs(20)).unwrap();
        ui.emit("user", say("time is up"));
        let stop = json!({"by":"user"});
        ui.emit("interrupt", EventDraft::new(ce::INTERRUPTED, &[], stop));
    });
    kernel.run_until_quiescent().unwrap();
    host.join().unwrap();
    kernel.run_until_quiescent().unwrap();
    let events = kernel.log().replay(1).unwrap();
    kernel.shutdown();
    events
}

fn replies(events: &[EventEnvelope]) -> Vec<Value> {
    let replies = events.iter().filter(|e| e.event_type == ce::OUTPUT_REPLY);
    replies.map(|e| e.payload.clone()).collect()
}

#[test]
fn a_running_tool_is_stopped_and_the_same_turn_ends_with_an_answer() {
    if own_home::ran_in_own_home() {
        return;
    }
    let events = asked_to_answer(false);
    let replies = replies(&events);
    assert_eq!(replies.len(), 1, "{replies:?}");
    assert_eq!(replies[0]["text"], "what I have");
}

#[test]
fn a_model_call_is_stopped_and_the_next_turn_brings_the_answer() {
    if own_home::ran_in_own_home() {
        return;
    }
    let events = asked_to_answer(true);
    let replies = replies(&events);
    assert_eq!(replies.len(), 2, "{replies:?}");
    assert_eq!(replies[0]["cancelled"], true);
    assert_eq!(replies[1]["text"], "what I have");
}

#[test]
fn an_expert_has_the_model_and_effort_that_the_conversation_has_when_it_is_sent() {
    isolated!();
    let chat = chat(limits());
    chat.send(&[
        expert("a", "nothing", false),
        with_model(expert("b", "nothing", false), "second"),
    ]);
    assert_eq!(chat.outcome("a")["result"]["text"], "all done");
    chat.outcome("b");
    let high = Some(json!("high"));
    let worker = |model: &str, effort: Option<Value>| ("worker".into(), model.into(), effort);
    // The second does not know this effort, so it goes by its own default.
    let mut expected = vec![worker("first", high), worker("second", None)];
    assert_eq!(chat.made(), expected);

    chat.session().set_effort(json!("low"));
    chat.until("effort", |e| e.payload["value"] == "low");
    chat.session().set_model("second");
    chat.until("model", |e| {
        e.event_type == ce::EXTERNAL_INPUT && e.payload["model"] == "n"
    });
    // Naming the model that is there already is not another model.
    chat.send(&[with_model(expert("c", "nothing", false), "second")]);
    chat.outcome("c");
    expected.push(worker("second", Some(json!("low"))));
    assert_eq!(chat.made(), expected);
    let requests = lines(&chat.root.join("main-sub-3.jsonl"), ce::MODEL_CALL_STARTED);
    assert!(requests.iter().all(|request| request["model"] == "n"));
}

fn lines(path: &Path, kind: &str) -> Vec<Value> {
    let text = std::fs::read_to_string(path).unwrap();
    let events = text.lines().map(|line| serde_json::from_str(line).unwrap());
    let events = events.filter(|event: &EventEnvelope| event.event_type == kind);
    events.map(|event| event.payload).collect()
}

#[test]
fn a_model_that_cannot_be_used_is_refused_with_those_that_can() {
    isolated!();
    let chat = chat(limits());
    chat.send(&[
        with_model(expert("a", "nothing", true), "third"),
        with_model(expert("b", "nothing", true), "keyless"),
    ]);
    for call in ["a", "b"] {
        let error = &chat.outcome(call)["error"];
        assert_eq!(error["code"], "ask.unknown_model");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains("There are: first, second."), "{message}");
    }
    assert!(chat.made().is_empty());
}

/// The description names it from when the conversation was opened.
#[test]
fn a_model_that_was_taken_out_of_the_catalog_is_reported_with_the_others() {
    isolated!();
    let chat = chat(limits());
    let path = chat.root.join(".lattice/models.json");
    let mut models: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    models["models"].as_object_mut().unwrap().remove("second");
    std::fs::write(path, models.to_string()).unwrap();
    chat.send(&[with_model(expert("a", "nothing", false), "second")]);
    let outcome = chat.outcome("a").to_string();
    assert!(outcome.contains("there are: first"), "{outcome}");
    assert!(!chat.began(1));
}

#[test]
fn the_recipe_makes_an_expert_for_the_model() {
    isolated!();
    drop(chat(limits()));
    let cfg = PresetConfig::from_env();
    let mut models = lattice::models::load().into_iter();
    let mut second = models.find(|entry| entry.id == "second").unwrap();
    second.adapter = "openai".into();
    let recipe = preset::expert_recipe(&cfg);
    let made = recipe("explorer", &(second, Some(json!("low")))).unwrap();
    let config = |name: &str| made.assembly.instances[name].config.clone().unwrap();
    assert_eq!(config("model")["model"], "n");
    assert_eq!(config("model")["thinking"], "low");
    assert_eq!(config("cmodel")["model"], "n");
    assert_eq!(config("loop")["model"], "n");
    assert!(!made.assembly.instances.contains_key("shell"));
}

#[test]
fn more_experts_than_there_is_room_for_wait_and_can_be_cancelled() {
    isolated!();
    let chat = chat(Limits {
        at_once: 1,
        ..limits()
    });
    chat.permission();
    let sent: Vec<_> = ["a", "b", "c"].map(|id| expert(id, WAIT, true)).into();
    chat.send(&sent);
    chat.until_began(1);
    let cancel = json!({"id":"stop","tool":"CancelExpert","arguments":{"job":2,"reason":"enough"}});
    chat.send(&[cancel]);
    assert_eq!(chat.outcome("stop")["result"]["cancellation"], "requested");
    let cancelled = chat.wake(2);
    assert_eq!(cancelled["interrupted"], "cancelled");
    assert_eq!(cancelled["stream"], Value::Null);
    let outcome = cancelled["cancellation"]["outcome"].as_str().unwrap();
    assert!(outcome.contains("nothing was done"), "{outcome}");
    assert!(!chat.began(2) && !chat.began(3));
    std::fs::write(chat.root.join("go"), "").unwrap();
    assert_eq!(chat.wake(1)["text"], "all done");
    assert_eq!(chat.wake(3)["text"], "all done");
    assert!(!chat.began(2));
    assert_eq!(chat.all(|e| e.event_type == ce::WAKE).len(), 3);
}

#[test]
fn esc_also_ends_a_call_whose_expert_still_waits_for_room() {
    isolated!();
    let chat = chat(Limits {
        at_once: 1,
        ..limits()
    });
    chat.permission();
    chat.send(&[
        expert("a", WAIT, false),
        expert("b", WAIT, false),
        expert("c", "nothing", true),
    ]);
    chat.until_began(1);
    chat.session().interrupt();
    for call in ["a", "b"] {
        assert_eq!(chat.outcome(call)["status"], "cancelled");
    }
    assert_eq!(chat.wake(3)["text"], "all done", "the background goes on");
    assert!(!chat.began(2));
}

fn at_the_time_limit(seconds: u64, prompt: &str) -> Value {
    let chat = chat(Limits {
        time: Duration::from_secs(seconds),
        ..limits()
    });
    chat.permission();
    chat.send(&[expert("a", prompt, false)]);
    let outcome = chat.outcome("a");
    assert_eq!(outcome["status"], "ok", "{outcome}");
    outcome["result"].clone()
}

#[test]
fn at_the_time_limit_a_running_command_is_stopped_and_the_work_comes_back() {
    isolated!();
    let result = at_the_time_limit(15, &format!("echo one\n{WAIT}\necho three"));
    assert_eq!(result["text"], "did 2 before");
    assert_eq!(result["limit"]["reached"], "time");
    assert_eq!(result["limit"]["answered"], true);
}

#[test]
fn at_the_time_limit_a_running_model_call_is_stopped_and_the_work_comes_back() {
    isolated!();
    let result = at_the_time_limit(15, "echo one\nthink\necho three");
    assert_eq!(result["text"], "did 2 before");
    assert_eq!(result["limit"]["reached"], "time");
}

#[test]
fn an_expert_that_does_not_answer_after_its_limit_is_ended_with_its_last_words() {
    isolated!();
    let chat = chat(Limits {
        time: Duration::from_secs(4),
        grace: Duration::from_secs(4),
        ..limits()
    });
    chat.permission();
    chat.send(&[expert("a", "!sleep 60", false)]);
    let result = chat.outcome("a")["result"].clone();
    assert_eq!(result["text"], "still at it");
    assert_eq!(result["limit"]["reached"], "time");
    assert_eq!(result["limit"]["answered"], false);
}

const LONG_WORK: &str = "echo 1\necho 2\necho 3\necho 4\necho full\necho 6";

/// The interruption takes the message down with the compaction it was read in.
#[test]
fn at_the_time_limit_a_compaction_is_stopped_and_the_work_comes_back() {
    isolated!();
    let summary = "Done: five commands State: fine Open: one command Facts: none";
    std::fs::write("summary", summary).unwrap();
    let result = at_the_time_limit(20, LONG_WORK);
    assert!(Path::new("compacting").exists(), "{result}");
    assert_eq!(result["text"], "did 5 before");
    assert_eq!(result["limit"]["answered"], true);
}

/// Every turn after it ends at once, so asking again and again gets nowhere.
#[test]
fn an_expert_whose_compaction_fails_after_its_limit_comes_back_soon() {
    isolated!();
    let chat = chat(Limits {
        time: Duration::from_secs(20),
        grace: Duration::from_secs(600),
        ..limits()
    });
    chat.permission();
    chat.send(&[expert("a", LONG_WORK, false)]);
    let outcome = chat.outcome("a");
    assert!(Path::new("compacting").exists(), "{outcome}");
    assert_eq!(
        outcome["error"]["code"], "ask.limit",
        "it never said a word"
    );
    assert_eq!(outcome["details"]["limit"]["answered"], false);
    let told = lines(&chat.root.join("main-sub-1.jsonl"), ce::USER_MESSAGE);
    let told = told
        .iter()
        .filter(|said| said["text"].to_string().contains("time is up"));
    assert_eq!(
        told.count(),
        4,
        "two messages, each recorded twice on its way"
    );
}

#[test]
fn an_expert_that_goes_on_past_its_rounds_is_ended_without_waiting_for_the_time() {
    isolated!();
    let chat = chat(Limits {
        rounds: 2,
        grace: Duration::from_secs(2),
        ..limits()
    });
    chat.permission();
    chat.send(&[expert("a", "!echo again", true)]);
    let body = chat.wake(1);
    assert_eq!(body["limit"]["reached"], "rounds");
    assert_eq!(body["limit"]["answered"], false);
    let woken = chat.until("report", |e| e.event_type == ce::WAKE).payload;
    let summary = "job 1 was ended at its limit without an answer";
    assert_eq!(woken["summary"], summary);
}

/// `/model` while an expert waits for room is for those that are sent later.
#[test]
fn an_expert_that_waits_keeps_the_model_it_was_sent_with() {
    isolated!();
    let chat = chat(Limits {
        at_once: 1,
        ..limits()
    });
    chat.permission();
    chat.send(&[expert("a", WAIT, true), expert("b", "nothing", true)]);
    chat.until_began(1);
    chat.session().set_model("second");
    chat.until("model", |e| {
        e.event_type == ce::EXTERNAL_INPUT && e.payload["model"] == "n"
    });
    std::fs::write(chat.root.join("go"), "").unwrap();
    chat.wake(2);
    let models: Vec<_> = chat.made().into_iter().map(|(_, model, _)| model).collect();
    assert_eq!(models, ["first", "first"]);
}

#[test]
fn waiting_for_the_person_does_not_count() {
    isolated!();
    let chat = chat(Limits {
        time: Duration::from_secs(12),
        ..limits()
    });
    chat.send(&[expert("a", "echo one", false)]);
    let question = chat.until("question", |e| e.event_type == op::AUTH_REQUESTED);
    std::thread::sleep(Duration::from_secs(13));
    chat.session().authorize_once(&question.id).unwrap();
    let result = chat.outcome("a")["result"].clone();
    assert_eq!(result["text"], "all done");
    assert_eq!(result["limit"], Value::Null);
}

#[test]
fn an_expert_that_goes_past_its_rounds_is_called_in() {
    isolated!();
    let chat = chat(Limits {
        rounds: 2,
        ..limits()
    });
    chat.permission();
    chat.send(&[expert("a", "echo 1\necho 2\necho 3\necho 4", true)]);
    let body = chat.wake(1);
    assert_eq!(body["text"], "did 3 before");
    assert_eq!(body["limit"]["reached"], "rounds");
    let woken = chat.until("report", |e| e.event_type == ce::WAKE).payload;
    assert_eq!(woken["summary"], "job 1 answered at its limit");
}
