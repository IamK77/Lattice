//! The production loop on the standard services, with a controlled model only.
#![cfg(unix)]
use std::collections::VecDeque;
use std::path::Path;

use lattice::components::{reflexion_loop as rl, scripted_model};
use lattice::preset::{self, PresetConfig};
use lattice::{
    core_events as ce, Component, Ctx, EventDraft, EventEnvelope, Kernel, KernelOptions,
};
use serde_json::{json, Value};

#[path = "reflexion/assembly.rs"]
mod assembly;
#[path = "support/command_gate.rs"]
mod command_gate;
#[path = "reflexion/context.rs"]
mod context;
#[path = "reflexion/lifecycle.rs"]
mod lifecycle;
#[path = "reflexion/native.rs"]
mod native;
#[path = "reflexion/published.rs"]
mod published;
#[path = "reflexion/recovery.rs"]
mod recovery;

struct Model {
    outcomes: VecDeque<Value>,
}
impl Component for Model {
    fn handle(&mut self, port: &str, request: &EventEnvelope, ctx: &mut Ctx) {
        if port != "request" {
            return;
        }
        let mut outcome = self.outcomes.pop_front().expect("unexpected model call");
        if outcome.is_null() {
            return;
        } // controlled in-flight request, no sleep
        if let Some(message) = outcome["fail"].as_str() {
            ctx.fail(
                "controlled model failure",
                message,
                std::slice::from_ref(&request.id),
            );
            return;
        }
        if let Some(verdict) = outcome.get_mut("review") {
            for evidence in verdict["evidence"].as_array_mut().unwrap() {
                if evidence == "$last" {
                    let event = ctx
                        .log()
                        .find_back(|e| e.event_type == ce::TOOL_EXEC_COMPLETED)
                        .unwrap()
                        .unwrap();
                    *evidence = json!(event.id);
                } else if evidence == "$candidate" {
                    let event = ctx
                        .log()
                        .find_back(|e| {
                            e.source == "model" && e.event_type == ce::MODEL_CALL_COMPLETED
                        })
                        .unwrap()
                        .unwrap();
                    *evidence = json!(event.id);
                } else if evidence == "$wake" {
                    let event = ctx
                        .log()
                        .find_back(|e| e.event_type == ce::WAKE)
                        .unwrap()
                        .unwrap();
                    *evidence = json!(event.id);
                }
            }
            outcome = json!({"status":"ok","text":verdict.to_string()});
        }
        if let Some(mode) = request.payload.get("presentation") {
            outcome["presentation"] = mode.clone();
        }
        ctx.emit(
            "result",
            EventDraft::new(ce::MODEL_CALL_COMPLETED, &[&request.id], outcome),
        );
    }
}

fn config(dir: &Path) -> PresetConfig {
    PresetConfig {
        adapter: "scripted".into(),
        model: "scripted".into(),
        base_url: String::new(),
        key_env: String::new(),
        workspace: Some(dir.to_string_lossy().into_owned()),
        context_window: 128000,
        usage_input_field: "input_tokens".into(),
        profile: None,
        catalog_problems: vec![],
        system: "Test system rules".into(),
        scripted: None,
        thinking: None,
        overlay: None,
        assembly: None,
    }
}

fn start(dir: &Path, ledger: Option<&Path>, outcomes: Vec<Value>, limits: Value) -> Kernel {
    start_with(dir, ledger, outcomes, limits, json!({}))
}

fn start_with(
    dir: &Path,
    ledger: Option<&Path>,
    outcomes: Vec<Value>,
    limits: Value,
    configs: Value,
) -> Kernel {
    let (registry, mut factories, mut assembly) = preset::standard(&config(dir)).unwrap();
    factories.insert(
        scripted_model::NAME.into(),
        Box::new(move |config| -> Box<dyn Component> {
            if config.is_some_and(|c| c["reflexionTestMain"] == true) {
                Box::new(Model {
                    outcomes: outcomes.clone().into(),
                })
            } else {
                Box::new(scripted_model::ScriptedModel::from_config(config))
            }
        }),
    );
    let loop_instance = assembly.instances.get_mut("loop").unwrap();
    loop_instance.component = rl::NAME.into();
    loop_instance.config = Some(limits);
    assembly.instances.get_mut("trust").unwrap().config =
        Some(json!({"stance":"ask","grants":dir.join("grants.json")}));
    assembly
        .instances
        .get_mut("model")
        .unwrap()
        .config
        .get_or_insert(json!({}))["reflexionTestMain"] = json!(true);
    for (name, config) in configs.as_object().unwrap() {
        assembly
            .instances
            .get_mut(name)
            .unwrap()
            .config
            .get_or_insert(json!({}))
            .as_object_mut()
            .unwrap()
            .extend(config.as_object().unwrap().clone());
    }
    let mut kernel = Kernel::start(
        &assembly,
        &registry,
        &mut factories,
        KernelOptions {
            stream: Some("reflexion-test".into()),
            log_file: ledger.map(Path::to_path_buf),
            ..KernelOptions::default()
        },
    )
    .unwrap();
    kernel.adopt_factories(factories);
    kernel
}

fn settle(kernel: &mut Kernel) -> Vec<EventEnvelope> {
    kernel.run_until_quiescent().unwrap();
    let events = kernel.log().replay(1).unwrap();
    let faults: Vec<_> = events
        .iter()
        .filter(|e| matches!(e.event_type.as_str(), ce::ERROR | ce::COMPONENT_CRASHED))
        .collect();
    assert!(faults.is_empty(), "{faults:?}");
    events
}
fn input(kernel: &mut Kernel, text: &str) {
    kernel.injector("ui").emit(
        "user",
        EventDraft::new(ce::USER_MESSAGE, &[], json!({"text":text})),
    );
}
fn text(text: &str) -> Value {
    json!({"status":"ok","text":text})
}
fn review(verdict: &str, basis: &str, evidence: Vec<&str>, reflection: &str) -> Value {
    json!({"review":{"verdict":verdict,"basis":basis,"evidence":evidence,"reflection":reflection,"message":"The required result could not be established"}})
}
fn write(id: &str, content: &str) -> Value {
    json!({"status":"ok","toolCalls":[{"id":id,"tool":"Write","arguments":{"path":"answer.txt","content":content}}]})
}
fn asks(events: &[EventEnvelope]) -> Vec<&EventEnvelope> {
    events
        .iter()
        .filter(|e| e.source == "loop" && e.event_type == ce::MODEL_CALL_STARTED)
        .collect()
}
fn replies(events: &[EventEnvelope]) -> Vec<&EventEnvelope> {
    events
        .iter()
        .filter(|e| e.event_type == ce::OUTPUT_REPLY)
        .collect()
}
fn latest_request(events: &[EventEnvelope]) -> &EventEnvelope {
    events
        .iter()
        .rev()
        .find(|e| e.source == "ctx" && e.event_type == ce::MODEL_CALL_STARTED)
        .unwrap()
}
fn answer(kernel: &mut Kernel, request: &EventEnvelope, mut outcome: Value) {
    if let Some(mode) = request.payload.get("presentation") {
        outcome["presentation"] = mode.clone();
    }
    kernel.injector("model").emit(
        "result",
        EventDraft::new(ce::MODEL_CALL_COMPLETED, &[&request.id], outcome),
    );
}

#[test]
fn real_tool_evidence_drives_repair_and_only_the_accepted_candidate_is_replied() {
    let dir = tempfile::tempdir().unwrap();
    let mut kernel = start(
        dir.path(),
        None,
        vec![
            write("draft", "wrong"),
            text("first candidate"),
            review(
                "revise",
                "observed",
                vec!["$last"],
                "Inspect the file contents and replace wrong with corrected",
            ),
            write("repair", "corrected"),
            text("corrected candidate"),
            review("accept", "observed", vec!["$last"], ""),
        ],
        json!({}),
    );
    input(&mut kernel, "write corrected to answer.txt");
    let events = settle(&mut kernel);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("answer.txt")).unwrap(),
        "corrected"
    );
    assert_eq!(asks(&events).len(), 6);
    assert_eq!(replies(&events).len(), 1);
    assert_eq!(replies(&events)[0].payload["text"], "corrected candidate");
    assert_eq!(
        replies(&events)[0].payload["verification"]["basis"],
        "observed"
    );
    assert!(asks(&events)[3].payload["input"]["parts"]
        .to_string()
        .contains("replace wrong with corrected"));
    let tools = &asks(&events)[0].payload["tools"];
    assert!(!tools.is_null() && tools != &json!([]));
    assert!(
        asks(&events)
            .iter()
            .all(|ask| &ask.payload["tools"] == tools),
        "execution, verification and repair must retain the same tool definitions"
    );
    assert!(asks(&events)[3].payload.get("toolChoice").is_none());
    assert!(events
        .iter()
        .filter(|e| e.event_type == ce::MODEL_CALL_STARTED && e.payload["presentation"] == "hidden")
        .all(|e| e.payload["toolChoice"] == "none"));
    assert!(asks(&events)[0].payload.get("toolChoice").is_none());
    assert_eq!(asks(&events)[2].payload["presentation"], "hidden");
    assert_eq!(asks(&events)[0].payload["presentation"], "deferred");
    assert!(asks(&events)
        .iter()
        .all(|e| e.payload.get("purpose").is_none()));
    let writes: Vec<_> = events
        .iter()
        .filter(|e| e.event_type == ce::TOOL_EXEC_COMPLETED)
        .collect();
    assert_eq!(writes.len(), 2);
    assert!(writes.iter().all(|e| e.payload["status"] == "ok"));
    for call in ["draft", "repair"] {
        assert_eq!(
            events
                .iter()
                .filter(|e| e.event_type == ce::TOOL_EXEC_STARTED && e.payload["call"] == call)
                .map(|e| e.source.as_str())
                .collect::<Vec<_>>(),
            ["loop", "expert-review", "operations", "trust"]
        );
    }
    kernel.shutdown();
}

#[test]
fn unsupported_acceptance_and_invalid_verdicts_do_not_release_candidates() {
    for verdict in [
        review("accept", "observed", vec!["fabricated"], ""),
        review("accept", "observed", vec![], ""),
        review("accept", "unverified", vec![], ""),
        text("looks fine"),
        write("verifier-must-not-write", "bad"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut kernel = start(
            dir.path(),
            None,
            vec![text("private candidate"), verdict],
            json!({}),
        );
        input(&mut kernel, "task");
        let events = settle(&mut kernel);
        assert_eq!(asks(&events).len(), 2);
        assert_eq!(replies(&events).len(), 1);
        assert_eq!(
            replies(&events)[0].payload["verification"]["basis"],
            "unverified"
        );
        assert!(!replies(&events)[0].payload["text"]
            .as_str()
            .unwrap()
            .contains("private candidate"));
        assert!(!dir.path().join("answer.txt").exists());
        kernel.shutdown();
    }
}

#[test]
fn tool_failures_cannot_be_relabelled_as_observed_success_or_pure_reasoning() {
    for verdict in [
        review("accept", "observed", vec!["$last"], ""),
        review("accept", "reasoned", vec![], ""),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let fail = json!({"status":"ok","toolCalls":[{"id":"read","tool":"Read","arguments":{"path":"missing"}}]});
        let mut kernel = start(
            dir.path(),
            None,
            vec![fail, text("private candidate"), verdict],
            json!({}),
        );
        input(&mut kernel, "task");
        let events = settle(&mut kernel);
        assert_eq!(
            replies(&events)[0].payload["verification"]["basis"],
            "unverified"
        );
        assert!(events
            .iter()
            .any(|e| e.event_type == ce::TOOL_EXEC_COMPLETED && e.payload["status"] == "error"));
        kernel.shutdown();
    }
}

#[test]
fn ordinary_conversation_preserves_prior_material_without_claiming_external_verification() {
    let dir = tempfile::tempdir().unwrap();
    let mut kernel = start(
        dir.path(),
        None,
        vec![
            text("first answer"),
            review("accept", "reasoned", vec![], ""),
            text("follow-up answer"),
            review("accept", "reasoned", vec![], ""),
        ],
        json!({}),
    );
    input(&mut kernel, "first question");
    let first = settle(&mut kernel);
    let candidate = first
        .iter()
        .find(|e| e.event_type == ce::MODEL_CALL_COMPLETED && e.payload["text"] == "first answer")
        .unwrap();
    input(&mut kernel, "what about the previous answer?");
    let events = settle(&mut kernel);
    assert_eq!(replies(&events).len(), 2);
    assert_eq!(
        replies(&events)[1].payload["verification"]["basis"],
        "reasoned"
    );
    assert!(asks(&events)[2].payload["input"]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .any(|part| part["event"] == candidate.id));
    kernel.shutdown();
}

#[test]
fn new_input_during_verification_invalidates_the_old_candidate_and_keeps_its_causes() {
    let dir = tempfile::tempdir().unwrap();
    let mut kernel = start(
        dir.path(),
        None,
        vec![
            text("stale candidate"),
            Value::Null,
            text("updated candidate"),
            review("accept", "reasoned", vec![], ""),
        ],
        json!({}),
    );
    input(&mut kernel, "first question");
    let waiting = settle(&mut kernel);
    let request = latest_request(&waiting).clone();
    input(&mut kernel, "new requirement");
    settle(&mut kernel);
    answer(
        &mut kernel,
        &request,
        text(&review("accept", "reasoned", vec![], "")["review"].to_string()),
    );
    let events = settle(&mut kernel);
    assert_eq!(replies(&events).len(), 1);
    assert_eq!(replies(&events)[0].payload["text"], "updated candidate");
    let new_input = events
        .iter()
        .find(|e| {
            e.event_type == ce::USER_MESSAGE
                && e.source == "skills"
                && e.payload["text"] == "new requirement"
        })
        .unwrap();
    assert!(asks(&events)[2].causes.contains(&new_input.id));
    assert!(asks(&events)[2].payload["workInputs"]
        .as_array()
        .unwrap()
        .contains(&json!(new_input.id)));
    // A duplicate old verdict must not create another reply or consume another step.
    answer(&mut kernel, &request, text("late old result"));
    let late = settle(&mut kernel);
    assert_eq!(replies(&late).len(), 1);
    assert_eq!(asks(&late).len(), 4);
    kernel.shutdown();
}

#[test]
fn repair_and_total_call_budgets_stop_without_an_unverified_success() {
    for (limits, count) in [(json!({"maxRepairs":1}), 4), (json!({"maxSteps":2}), 2)] {
        let dir = tempfile::tempdir().unwrap();
        let mut kernel = start(
            dir.path(),
            None,
            vec![
                text("candidate"),
                review("revise", "unverified", vec![], "Check the actual result"),
                text("still wrong"),
                review("revise", "unverified", vec![], "Use a different approach"),
            ],
            limits,
        );
        input(&mut kernel, "task");
        let events = settle(&mut kernel);
        assert_eq!(asks(&events).len(), count);
        assert_eq!(replies(&events).len(), 1);
        assert!(
            replies(&events)[0].payload["verification"]["basis"] == "unverified"
                || !replies(&events)[0].payload["error"].is_null()
        );
        kernel.shutdown();
    }
}

#[test]
fn restart_retains_reflection_but_never_replays_work_or_accepts_a_late_verdict() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = dir.path().join("workflow.ledger");
    let mut kernel = start(
        dir.path(),
        Some(&ledger),
        vec![
            text("draft"),
            review(
                "revise",
                "unverified",
                vec![],
                "Inspect state before editing",
            ),
            Value::Null,
        ],
        json!({}),
    );
    input(&mut kernel, "task");
    let before = settle(&mut kernel);
    kernel.shutdown();
    let mut kernel = start(
        dir.path(),
        Some(&ledger),
        vec![text("continued"), review("accept", "reasoned", vec![], "")],
        json!({}),
    );
    let reopened = settle(&mut kernel);
    assert_eq!(asks(&reopened).len(), asks(&before).len());
    assert!(replies(&reopened).is_empty());
    let old_verifier = before
        .iter()
        .find(|e| {
            e.source == "ctx"
                && e.event_type == ce::MODEL_CALL_STARTED
                && e.payload["presentation"] == "hidden"
        })
        .unwrap();
    let verdict = review("accept", "reasoned", vec![], "")["review"].to_string();
    answer(&mut kernel, old_verifier, text(&verdict));
    answer(
        &mut kernel,
        latest_request(&before),
        write("late-action", "must not execute"),
    );
    let late = settle(&mut kernel);
    assert_eq!(asks(&late).len(), asks(&before).len());
    assert!(replies(&late).is_empty());
    assert!(!dir.path().join("answer.txt").exists());
    input(&mut kernel, "continue after checking the current state");
    let events = settle(&mut kernel);
    let next = asks(&events)[asks(&before).len()];
    assert!(next.payload["input"]["parts"]
        .to_string()
        .contains("Inspect state before editing"));
    assert_eq!(replies(&events)[0].payload["text"], "continued");
    kernel.shutdown();
}

#[test]
fn invalid_limits_are_rejected_instead_of_silently_using_defaults() {
    for config in [
        json!({"maxSteps":1}),
        json!({"maxSteps":1025}),
        json!({"maxRepairs":17}),
        json!({"maxSteps":null}),
        json!({"maxRepairs":-1}),
        json!({"maxSteps":"8"}),
    ] {
        assert!(rl::validate_config(Some(&config)).is_err(), "{config}");
    }
    for config in [
        json!({}),
        json!({"maxSteps":2,"maxRepairs":0}),
        json!({"maxSteps":1024,"maxRepairs":16}),
    ] {
        rl::validate_config(Some(&config)).unwrap();
    }
}
