//! The loop's `finish` options: which tool ends a turn, how many tool rounds a
//! turn may take, and whether a plain answer may end it.
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;

use lattice::components::{context_gate, minimal_loop, model_common, scripted_model, silent_ui};
use lattice::core_events as ce;
use lattice::{
    AssemblyManifest, Component, ComponentInstance, Ctx, EventDraft, EventEnvelope, Factory,
    Kernel, KernelOptions, PortDecl, Wire,
};
use serde_json::{json, Value};

const REMINDER: &str = "Hand in your move with act.";

/// Plays its script, then leaves calls unanswered, so a test can restart a
/// stream in the middle of a turn.
struct Model(VecDeque<Value>);
impl Component for Model {
    fn handle(&mut self, port: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        if port != "request" {
            return;
        }
        if let Some(answer) = self.0.pop_front() {
            ctx.emit(
                "result",
                EventDraft::new(ce::MODEL_CALL_COMPLETED, &[&event.id], answer),
            );
        }
    }
}

/// Returns its arguments as the result payload, or breaks down on request.
struct Tools;
impl Component for Tools {
    fn handle(&mut self, _: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        let mut result = event.payload["arguments"].clone();
        if result["break"] == true {
            ctx.fail("run", "broken", std::slice::from_ref(&event.id));
            return;
        }
        if result["wake"] == true {
            ctx.emit(
                "wake",
                EventDraft::new(
                    ce::WAKE,
                    &[&event.id],
                    json!({"source": "probe", "summary": "news"}),
                ),
            );
        }
        result["call"] = event.payload["call"].clone();
        ctx.emit(
            "outcome",
            EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[&event.id], result),
        );
    }
}

fn start(config: Value, script: Vec<Value>, ledger: Option<&Path>, gated: bool) -> Kernel {
    let mut tools = scripted_model::manifest();
    tools.name = "fixture-tools".into();
    tools.inputs = vec![PortDecl::new("execute", &[ce::TOOL_EXEC_STARTED])];
    tools.outputs = vec![
        PortDecl::new("outcome", &[ce::TOOL_EXEC_COMPLETED]),
        PortDecl::new("wake", &[ce::WAKE]),
    ];
    tools.tools = ["act", "look"]
        .map(|name| json!({"name": name, "description": "", "parameters": {"type": "object"}}))
        .to_vec();
    tools.implements.clear();
    let registry = [
        silent_ui::manifest(),
        minimal_loop::manifest(),
        scripted_model::manifest(),
        context_gate::manifest(),
        tools,
    ]
    .into_iter()
    .map(|manifest| (manifest.name.clone(), manifest))
    .collect();
    let mut factories: HashMap<String, Factory> = HashMap::new();
    factories.insert(
        silent_ui::NAME.into(),
        Box::new(|_| Box::new(silent_ui::SilentUi::new(Arc::default()))),
    );
    factories.insert(
        minimal_loop::NAME.into(),
        Box::new(|config| Box::new(minimal_loop::MinimalLoop::from_config(config))),
    );
    factories.insert(
        context_gate::NAME.into(),
        Box::new(|config| Box::new(context_gate::ContextGate::from_config(config))),
    );
    let mut script = Some(VecDeque::from(script));
    factories.insert(
        scripted_model::NAME.into(),
        Box::new(move |_| Box::new(Model(script.take().unwrap()))),
    );
    factories.insert("fixture-tools".into(), Box::new(|_| Box::new(Tools)));
    let mut instances = vec![
        ("ui", silent_ui::NAME, None),
        ("loop", minimal_loop::NAME, Some(config)),
        ("model", scripted_model::NAME, None),
        ("tools", "fixture-tools", None),
    ];
    let mut wires = vec![
        Wire::new("ui.user", "loop.input"),
        Wire::new("model.result", "loop.model"),
        Wire::new("loop.run", "tools.execute"),
        Wire::new("tools.outcome", "loop.tools"),
        Wire::new("tools.wake", "loop.input"),
        Wire::new("loop.out", "ui.display"),
    ];
    if gated {
        instances.push(("gate", context_gate::NAME, None));
        wires.push(Wire::new("loop.ask", "gate.ask"));
        wires.push(Wire::new("gate.forward", "model.request"));
    } else {
        wires.push(Wire::new("loop.ask", "model.request"));
    }
    let assembly = AssemblyManifest {
        instances: instances
            .into_iter()
            .map(|(id, component, config)| (id.into(), ComponentInstance::new(component, config)))
            .collect(),
        wires,
    };
    Kernel::start(
        &assembly,
        &registry,
        &mut factories,
        KernelOptions {
            stream: Some("finish".into()),
            log_file: ledger.map(Into::into),
            ..Default::default()
        },
    )
    .unwrap()
}

fn say(kernel: &mut Kernel, text: &str) {
    kernel.injector("ui").emit(
        "user",
        EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": text})),
    );
    kernel.run_until_quiescent().unwrap();
}

/// One turn from one message, with no kernel or component error.
fn turn(finish: Value, script: Vec<Value>) -> Vec<EventEnvelope> {
    let mut kernel = start(json!({"finish": finish}), script, None, false);
    say(&mut kernel, "go");
    let events = kernel.shutdown().replay(1).unwrap();
    assert!(of(&events, ce::ERROR).is_empty(), "{events:#?}");
    events
}

fn call(id: &str, tool: &str, arguments: Value) -> Value {
    json!({"id": id, "tool": tool, "arguments": arguments})
}

fn calls(calls: Vec<Value>) -> Value {
    json!({"status": "ok", "toolCalls": calls})
}

fn look(id: &str) -> Value {
    calls(vec![call(id, "look", json!({"status": "ok"}))])
}

fn act(id: &str) -> Value {
    calls(vec![call(id, "act", json!({"status": "ok"}))])
}

fn says(text: &str) -> Value {
    json!({"status": "ok", "text": text})
}

fn of<'a>(events: &'a [EventEnvelope], kind: &str) -> Vec<&'a EventEnvelope> {
    events.iter().filter(|e| e.event_type == kind).collect()
}

/// The names offered on each request the loop itself made.
fn offers(events: &[EventEnvelope]) -> Vec<Vec<&str>> {
    of(events, ce::MODEL_CALL_STARTED)
        .into_iter()
        .filter(|e| e.source == "loop")
        .map(|e| {
            e.payload["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|tool| tool["name"].as_str().unwrap())
                .collect()
        })
        .collect()
}

fn inline(ask: &EventEnvelope) -> Vec<&Value> {
    ask.payload["input"]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|part| part.get("inline"))
        .collect()
}

fn reminders(events: &[EventEnvelope]) -> usize {
    of(events, ce::MODEL_CALL_STARTED)
        .into_iter()
        .filter(|e| e.source == "loop" && !inline(e).is_empty())
        .count()
}

fn requiring_act() -> Value {
    json!({"tools": ["act"], "require": {"reminder": REMINDER}})
}

#[test]
fn a_successful_finish_tool_ends_the_turn_without_asking_again() {
    let events = turn(json!({"tools": ["act"]}), vec![act("c1"), says("extra")]);
    assert_eq!(of(&events, ce::MODEL_CALL_STARTED).len(), 1);
    let result = of(&events, ce::TOOL_EXEC_COMPLETED)[0];
    let reply = of(&events, ce::OUTPUT_REPLY);
    assert_eq!(reply.len(), 1);
    let answer = of(&events, ce::MODEL_CALL_COMPLETED)[0];
    let causes = [result.id.clone(), answer.id.clone()];
    assert_eq!(reply[0].causes, causes);
    assert!(reply[0].payload["text"].is_null());
    assert_eq!(reply[0].payload["cancelled"], false);
    assert_eq!(
        reply[0].payload["finishedBy"],
        json!({"call": "c1", "tool": "act"})
    );
    let ended = of(&events, ce::TURN_COMPLETED);
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].causes, causes);
}

#[test]
fn a_frontend_sees_the_turn_end_when_a_finish_tool_ends_it() {
    let events = turn(json!({"tools": ["act"]}), vec![look("c1"), act("c2")]);
    let mut activity = lattice::view::activity::Activity::default();
    for event in &events {
        activity.observe(event);
        if event.event_type == ce::TOOL_EXEC_COMPLETED {
            assert!(activity.busy, "the turn is still running");
        }
    }
    assert!(activity.done && !activity.busy, "{activity:?}");
}

#[test]
fn a_call_that_never_answers_does_not_lose_the_finish() {
    // The finish tool has already succeeded when the round's last call is
    // interrupted, so the interruption is what closes the round.
    let mut kernel = start(
        json!({"finish": {"tools": ["act"]}}),
        vec![calls(vec![
            call("c1", "act", json!({"status": "ok"})),
            call("c2", "look", json!({"break": true})),
        ])],
        None,
        false,
    );
    say(&mut kernel, "go");
    let events = kernel.shutdown().replay(1).unwrap();
    let position = |kind: &str| events.iter().position(|e| e.event_type == kind).unwrap();
    assert!(position(ce::TOOL_EXEC_COMPLETED) < position(ce::INTERRUPTED));
    assert!(position(ce::INTERRUPTED) < position(ce::TURN_COMPLETED));
    assert_eq!(of(&events, ce::MODEL_CALL_STARTED).len(), 1);
    assert_eq!(
        of(&events, ce::OUTPUT_REPLY)[0].payload["finishedBy"]["call"],
        "c1"
    );
}

#[test]
fn without_options_a_finish_tool_is_an_ordinary_tool_and_an_answer_ends_the_turn() {
    for config in [json!({}), json!({"finish": null}), json!({"finish": {}})] {
        let mut kernel = start(config, vec![act("c1"), says("done")], None, false);
        say(&mut kernel, "go");
        let events = kernel.shutdown().replay(1).unwrap();
        assert_eq!(offers(&events), [["act", "look"], ["act", "look"]]);
        assert_eq!(reminders(&events), 0);
        assert_eq!(
            of(&events, ce::OUTPUT_REPLY)[0].payload,
            json!({"text": "done", "error": null, "cancelled": false})
        );
    }
}

#[test]
fn the_rest_of_the_round_is_recorded_before_the_turn_ends() {
    // One call after the finish tool returns, and one the kernel has to settle
    // because nothing provides it.
    let events = turn(
        json!({"tools": ["act"]}),
        vec![calls(vec![
            call("c1", "act", json!({"status": "ok"})),
            call("c2", "look", json!({"status": "ok"})),
            call("c3", "missing", json!({})),
        ])],
    );
    let last = events
        .iter()
        .rposition(|e| e.event_type == ce::TOOL_EXEC_COMPLETED || e.event_type == ce::INTERRUPTED)
        .unwrap();
    let ended = events
        .iter()
        .position(|e| e.event_type == ce::TURN_COMPLETED)
        .unwrap();
    assert_eq!(of(&events, ce::TOOL_EXEC_COMPLETED).len(), 2);
    assert_eq!(of(&events, ce::INTERRUPTED).len(), 1);
    assert!(last < ended);
    assert_eq!(of(&events, ce::MODEL_CALL_STARTED).len(), 1);
    assert_eq!(
        of(&events, ce::OUTPUT_REPLY)[0].payload["finishedBy"]["call"],
        "c1"
    );
}

#[test]
fn a_failed_finish_tool_goes_back_to_the_model_and_counts_as_a_round() {
    let events = turn(
        json!({"tools": ["act"], "maxToolRounds": 1}),
        vec![
            calls(vec![call("c1", "act", json!({"status": "error"}))]),
            act("c2"),
        ],
    );
    assert_eq!(offers(&events), [vec!["act", "look"], vec!["act"]]);
    assert_eq!(
        of(&events, ce::OUTPUT_REPLY)[0].payload["finishedBy"]["call"],
        "c2"
    );
}

#[test]
fn a_deferred_finish_tool_counts_by_its_own_name() {
    let wrapped = call(
        "c1",
        lattice::contracts::component::DEFERRED_DISPATCHER,
        json!({"tool": "act", "arguments": {"status": "ok"}}),
    );
    let events = turn(json!({"tools": ["act"]}), vec![calls(vec![wrapped])]);
    assert_eq!(of(&events, ce::TURN_COMPLETED).len(), 1);
    assert_eq!(
        of(&events, ce::OUTPUT_REPLY)[0].payload["finishedBy"]["tool"],
        "act"
    );
}

#[test]
fn input_that_arrives_during_the_finish_tool_starts_the_next_turn() {
    let events = turn(
        json!({"tools": ["act"]}),
        vec![
            calls(vec![call(
                "c1",
                "act",
                json!({"status": "ok", "wake": true}),
            )]),
            says("heard"),
        ],
    );
    let wake = of(&events, ce::WAKE)[0];
    let asks = of(&events, ce::MODEL_CALL_STARTED);
    assert_eq!(asks.len(), 2);
    assert!(asks[1].causes.contains(&wake.id));
    assert_eq!(asks[1].payload["workInputs"], json!([wake.id]));
    assert_eq!(of(&events, ce::TURN_COMPLETED).len(), 2);
}

#[test]
fn after_the_round_limit_only_finish_tools_are_offered_until_the_turn_ends() {
    let mut kernel = start(
        json!({"finish": {"tools": ["act"], "maxToolRounds": 2}}),
        vec![
            look("c1"),
            look("c2"),
            act("c3"),
            says("a new turn starts from zero"),
        ],
        None,
        false,
    );
    say(&mut kernel, "one");
    say(&mut kernel, "two");
    let events = kernel.shutdown().replay(1).unwrap();
    assert_eq!(
        offers(&events),
        [
            vec!["act", "look"],
            vec!["act", "look"],
            vec!["act"],
            vec!["act", "look"]
        ]
    );
    let asks = of(&events, ce::MODEL_CALL_STARTED);
    assert!(asks.iter().all(|e| e.payload.get("toolChoice").is_none()));
}

#[test]
fn a_round_limit_without_finish_tools_leaves_only_an_answer() {
    let mut kernel = start(
        json!({"finish": {"maxToolRounds": 1}}),
        vec![look("c1"), says("done"), says("a new turn")],
        None,
        false,
    );
    say(&mut kernel, "one");
    say(&mut kernel, "two");
    let events = kernel.shutdown().replay(1).unwrap();
    // The tools stay, and the request says that none may be called.
    assert_eq!(offers(&events), vec![vec!["act", "look"]; 3]);
    let asks = of(&events, ce::MODEL_CALL_STARTED);
    let choices: Vec<_> = asks.iter().map(|e| e.payload.get("toolChoice")).collect();
    assert_eq!(choices, [None, Some(&json!("none")), None]);
    assert_eq!(of(&events, ce::OUTPUT_REPLY)[0].payload["text"], "done");
}

#[test]
fn waiting_for_background_work_does_not_restart_the_count() {
    let mut kernel = start(
        json!({"finish": {"tools": ["act"], "maxToolRounds": 1}}),
        vec![
            calls(vec![call(
                "c1",
                "look",
                json!({"status": "ok", "continuation": "wait"}),
            )]),
            act("c2"),
        ],
        None,
        false,
    );
    say(&mut kernel, "go");
    assert!(of(&kernel.log().replay(1).unwrap(), ce::TURN_COMPLETED).is_empty());
    kernel.injector("tools").emit(
        "wake",
        EventDraft::new(
            ce::WAKE,
            &[],
            json!({"source": "probe", "summary": "finished"}),
        ),
    );
    kernel.run_until_quiescent().unwrap();
    let events = kernel.shutdown().replay(1).unwrap();
    assert_eq!(of(&events, minimal_loop::WAITING).len(), 1);
    assert_eq!(offers(&events), [vec!["act", "look"], vec!["act"]]);
}

#[test]
fn a_plain_answer_is_reminded_once_and_the_reminder_is_not_repeated() {
    let events = turn(
        requiring_act(),
        vec![says("I would rather talk"), look("c1"), act("c2")],
    );
    let asks = of(&events, ce::MODEL_CALL_STARTED);
    assert_eq!(asks.len(), 3);
    let parts = asks[1].payload["input"]["parts"].as_array().unwrap();
    assert_eq!(
        parts.last().unwrap(),
        &json!({"inline": {"role": "user", "content": REMINDER}})
    );
    // The answer it is about comes right before it.
    let answer = of(&events, ce::MODEL_CALL_COMPLETED)[0];
    assert_eq!(parts[parts.len() - 2], json!({"event": answer.id}));
    for ask in &asks {
        let input = &ask.payload["input"];
        model_common::verify_fingerprint(
            input["parts"].as_array().unwrap(),
            input["fingerprint"].as_str(),
        )
        .unwrap();
    }
    assert!(inline(asks[0]).is_empty() && inline(asks[2]).is_empty());
    let replies = of(&events, ce::OUTPUT_REPLY);
    assert_eq!(replies.len(), 1, "the first answer did not end the turn");
    assert_eq!(replies[0].payload["finishedBy"]["call"], "c2");
}

#[test]
fn a_second_plain_answer_ends_the_turn_as_unfinished() {
    let mut kernel = start(
        json!({"finish": requiring_act()}),
        vec![says("no"), says("still no"), says("third"), act("c1")],
        None,
        false,
    );
    say(&mut kernel, "one");
    let events = kernel.log().replay(1).unwrap();
    assert_eq!(reminders(&events), 1);
    assert_eq!(
        of(&events, ce::OUTPUT_REPLY)[0].payload,
        json!({"text": "still no", "error": null, "cancelled": false,
               "finished": false, "reason": "finish_tool_missing"})
    );
    assert_eq!(of(&events, ce::TURN_COMPLETED).len(), 1);
    // The next turn gets its own reminder.
    say(&mut kernel, "two");
    let events = kernel.shutdown().replay(1).unwrap();
    assert_eq!(reminders(&events), 2);
    assert_eq!(
        of(&events, ce::OUTPUT_REPLY)[1].payload["finishedBy"]["call"],
        "c1"
    );
}

#[test]
fn cancelled_and_failed_calls_end_the_turn_without_a_reminder() {
    let failure = json!({"code": "x", "message": "down", "blame": "provider"});
    for (answer, cancelled) in [
        (json!({"status": "cancelled", "text": "par"}), true),
        (json!({"status": "error", "error": failure}), false),
    ] {
        let events = turn(requiring_act(), vec![answer, says("must not be asked")]);
        assert_eq!(of(&events, ce::MODEL_CALL_STARTED).len(), 1);
        let reply = &of(&events, ce::OUTPUT_REPLY)[0].payload;
        assert_eq!(reply["cancelled"], cancelled);
        assert!(reply.get("finished").is_none());
        assert_eq!(of(&events, ce::TURN_COMPLETED).len(), 1);
    }
}

#[test]
fn the_reminder_after_the_round_limit_still_offers_only_finish_tools() {
    let events = turn(
        json!({"tools": ["act"], "maxToolRounds": 1, "require": {"reminder": REMINDER}}),
        vec![look("c1"), says("done"), act("c2")],
    );
    assert_eq!(
        offers(&events),
        [vec!["act", "look"], vec!["act"], vec!["act"]]
    );
    assert_eq!(reminders(&events), 1);
    assert_eq!(of(&events, ce::TURN_COMPLETED).len(), 1);
}

#[test]
fn a_restart_keeps_the_round_count_and_the_used_reminder() {
    for gated in [false, true] {
        restart_in_the_middle_of_a_turn(gated);
    }
}

fn restart_in_the_middle_of_a_turn(gated: bool) {
    let temp = tempfile::tempdir().unwrap();
    let ledger = temp.path().join("stream.ledger");
    let config = json!({"finish":
        {"tools": ["act"], "maxToolRounds": 2, "require": {"reminder": REMINDER}}});
    // An earlier, finished turn must not count.
    let mut kernel = start(
        config.clone(),
        vec![
            says("first turn"),
            act("c1"),
            look("c2"),
            says("reminded now"),
        ],
        Some(&ledger),
        gated,
    );
    say(&mut kernel, "one");
    say(&mut kernel, "two");
    let events = kernel.shutdown().replay(1).unwrap();
    assert_eq!(of(&events, ce::TURN_COMPLETED).len(), 1);
    assert_eq!(reminders(&events), 2);
    let before = offers(&events).len();

    let mut kernel = start(config, vec![look("c3"), says("no")], Some(&ledger), gated);
    say(&mut kernel, "go on");
    let events = kernel.shutdown().replay(1).unwrap();
    assert_eq!(
        offers(&events)[before..],
        [vec!["act", "look"], vec!["act"]],
        "one round before the restart, one after"
    );
    assert_eq!(reminders(&events), 2, "no second reminder in the same turn");
    let last = of(&events, ce::OUTPUT_REPLY);
    assert_eq!(last.last().unwrap().payload["finished"], false);
}

#[test]
fn the_reminder_reaches_the_model_through_the_context_gate() {
    let mut kernel = start(
        json!({"finish": requiring_act()}),
        vec![says("no"), act("c1")],
        None,
        true,
    );
    say(&mut kernel, "go");
    let events = kernel.shutdown().replay(1).unwrap();
    assert!(of(&events, ce::ERROR).is_empty());
    let forwarded: Vec<_> = of(&events, ce::MODEL_CALL_STARTED)
        .into_iter()
        .filter(|e| e.source == "gate")
        .collect();
    assert_eq!(forwarded.len(), 2);
    let parts = forwarded[1].payload["input"]["parts"].as_array().unwrap();
    assert_eq!(
        parts.last().unwrap(),
        &json!({"inline": {"role": "user", "content": REMINDER}})
    );
    model_common::verify_fingerprint(parts, forwarded[1].payload["input"]["fingerprint"].as_str())
        .unwrap();
    assert_eq!(of(&events, ce::TURN_COMPLETED).len(), 1);
}

#[test]
fn wrong_options_stop_the_loop_at_startup() {
    for (finish, expected) in [
        (json!([["act"], 8, null]), "expected an object"),
        (json!({"tools": "act"}), "invalid type"),
        (json!({"tools": [""]}), "empty name"),
        (json!({"maxToolRounds": "8"}), "invalid type"),
        (json!({"maxToolRounds": 0}), "nonzero"),
        (json!({"maxRounds": 8}), "unknown field"),
        (json!({"require": {"reminder": "x"}}), "at least one tool"),
        (
            json!({"tools": ["act"], "require": {"reminder": " "}}),
            "must not be empty",
        ),
        (json!({"tools": ["act"], "require": {}}), "missing field"),
    ] {
        let mut kernel = start(
            json!({"finish": finish}),
            vec![says("must not be asked")],
            None,
            false,
        );
        say(&mut kernel, "go");
        let events = kernel.shutdown().replay(1).unwrap();
        let errors = of(&events, ce::ERROR);
        assert_eq!(errors[0].payload["code"], "core.component_failed");
        assert_eq!(errors[0].payload["detail"]["component"], "loop");
        assert_eq!(errors[0].payload["detail"]["phase"], "restore");
        let message = errors[0].payload["message"].as_str().unwrap();
        assert!(
            message.contains("`finish`") && message.contains(expected),
            "{finish}: {message}"
        );
        assert!(of(&events, ce::MODEL_CALL_STARTED).is_empty());
    }
}
