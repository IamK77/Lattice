use super::command_gate::CommandGate;
use super::*;
use lattice::components::{minimal_loop, operation_policy as op};
use std::time::{Duration, Instant};

fn run(command: &str) -> Value {
    json!({"status":"ok","toolCalls":[{"id":"job","tool":"Run","arguments":{"command":command}}]})
}

fn authorize_once(kernel: &mut Kernel, approve: bool) -> Vec<EventEnvelope> {
    let before = settle(kernel);
    let question = before
        .iter()
        .rev()
        .find(|e| e.event_type == op::AUTH_REQUESTED)
        .expect("the real operation gate must ask");
    assert!(!before
        .iter()
        .any(|e| e.event_type == ce::TOOL_EXEC_COMPLETED));
    kernel.injector("ui").emit("answer", EventDraft::new(ce::EXTERNAL_INPUT, &[], json!({"channel":op::ANSWER_CHANNEL,"request":question.id,"approve":approve,"scope":"once"})));
    settle(kernel)
}

fn release_and_wait(kernel: &mut Kernel, gate: &mut CommandGate) -> Vec<EventEnvelope> {
    let receiver = kernel.take_wake_receiver().unwrap();
    gate.release();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let events = settle(kernel);
        if events.iter().any(|e| e.event_type == ce::WAKE) {
            return events;
        }
        receiver
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
    }
}

fn parked(dir: &Path, gate: &CommandGate, rest: Vec<Value>, limits: Value) -> Kernel {
    let mut outcomes = vec![run(&gate.command)];
    outcomes.extend(rest);
    let mut kernel = start_with(
        dir,
        None,
        outcomes,
        limits,
        json!({"shell":{"yieldAfterMs":0},"operations":{"stance":"ask","rules":[]}}),
    );
    input(
        &mut kernel,
        "Run the job and verify its successful completion",
    );
    let events = authorize_once(&mut kernel, true);
    assert_eq!(asks(&events).len(), 1);
    assert_eq!(
        events
            .iter()
            .filter(|e| e.event_type == minimal_loop::WAITING)
            .count(),
        1
    );
    assert!(events
        .iter()
        .any(|e| e.event_type == ce::TOOL_EXEC_COMPLETED && e.payload["continuation"] == "wait"));
    assert!(replies(&events).is_empty());
    assert!(!events.iter().any(|e| e.event_type == ce::TURN_COMPLETED));
    kernel
}

#[test]
fn reopening_a_parked_job_keeps_its_budget_and_never_reexecutes_the_command() {
    let original = tempfile::tempdir().unwrap();
    let mut gate = CommandGate::new(0);
    let mut kernel = parked(
        original.path(),
        &gate,
        vec![
            text("finished"),
            review("accept", "observed", vec!["$wake"], ""),
        ],
        json!({}),
    );
    let before = settle(&mut kernel);
    let waiting = before
        .iter()
        .position(|e| e.event_type == minimal_loop::WAITING)
        .unwrap();
    release_and_wait(&mut kernel, &mut gate);
    kernel.shutdown();
    for end in [waiting + 1, before.len()] {
        let dir = tempfile::tempdir().unwrap();
        let ledger = dir.path().join("parked.jsonl");
        super::recovery::prefix(&ledger, &before[..end]);
        let mut kernel = start(
            dir.path(),
            Some(&ledger),
            vec![
                text("The old result is unknown; no command was replayed"),
                review("accept", "observed", vec!["$wake"], ""),
            ],
            json!({"maxSteps":2}),
        );
        let events = settle(&mut kernel);
        assert_eq!(
            asks(&events).len(),
            2,
            "restoration must not replenish the budget"
        );
        assert_eq!(replies(&events).len(), 1);
        assert_eq!(
            replies(&events)[0].payload["verification"]["basis"],
            "unverified"
        );
        assert!(replies(&events)[0].payload["error"]["message"]
            .as_str()
            .unwrap()
            .contains("budget"));
        assert_eq!(
            events
                .iter()
                .filter(|e| e.source == "loop" && e.event_type == ce::TOOL_EXEC_STARTED)
                .count(),
            1
        );
        kernel.shutdown();
    }
}

#[test]
fn actual_background_completion_not_the_wait_receipt_drives_verification() {
    for code in [0, 7] {
        let dir = tempfile::tempdir().unwrap();
        let mut gate = CommandGate::new(code);
        let verdict = if code == 0 {
            review("accept", "observed", vec!["$wake"], "")
        } else {
            review(
                "stop",
                "unverified",
                vec![],
                "The process did not exit successfully",
            )
        };
        let mut kernel = parked(
            dir.path(),
            &gate,
            vec![text(&format!("The exit code was {code}")), verdict],
            json!({}),
        );
        let events = release_and_wait(&mut kernel, &mut gate);
        let wakes: Vec<_> = events.iter().filter(|e| e.event_type == ce::WAKE).collect();
        assert_eq!(wakes.len(), 1);
        assert_eq!(wakes[0].payload["body"]["exit_code"], code);
        assert_eq!(asks(&events).len(), 3);
        assert_eq!(replies(&events).len(), 1);
        assert_eq!(
            replies(&events)[0].payload["verification"]["basis"],
            if code == 0 { "observed" } else { "unverified" }
        );
        kernel.shutdown();
    }
}

#[test]
fn a_new_question_while_parked_is_not_the_old_job_and_the_old_job_still_wakes() {
    let dir = tempfile::tempdir().unwrap();
    let mut gate = CommandGate::new(0);
    let mut kernel = parked(
        dir.path(),
        &gate,
        vec![
            text("An independent explanation"),
            review("accept", "reasoned", vec![], ""),
            text("The earlier job finished"),
            review("accept", "observed", vec!["$wake"], ""),
        ],
        json!({}),
    );
    input(
        &mut kernel,
        "A separate question: explain what a pure function means",
    );
    let before = settle(&mut kernel);
    assert_eq!(
        replies(&before)[0].payload["text"],
        "An independent explanation"
    );
    assert!(!before.iter().any(|e| e.event_type == ce::WAKE));
    let after = release_and_wait(&mut kernel, &mut gate);
    assert_eq!(replies(&after).len(), 2);
    assert_eq!(
        replies(&after)[1].payload["text"],
        "The earlier job finished"
    );
    assert_eq!(after.iter().filter(|e| e.event_type == ce::WAKE).count(), 1);
    kernel.shutdown();
}

#[test]
fn waking_an_unfinished_job_does_not_replenish_the_model_budget() {
    let dir = tempfile::tempdir().unwrap();
    let mut gate = CommandGate::new(0);
    let mut kernel = parked(
        dir.path(),
        &gate,
        vec![
            text("The job finished"),
            review("accept", "observed", vec!["$wake"], ""),
        ],
        json!({"maxSteps":2}),
    );
    let events = release_and_wait(&mut kernel, &mut gate);
    assert_eq!(asks(&events).len(), 2);
    assert_eq!(replies(&events).len(), 1);
    assert_eq!(
        replies(&events)[0].payload["verification"]["basis"],
        "unverified"
    );
    assert!(replies(&events)[0].payload["error"]["message"]
        .as_str()
        .unwrap()
        .contains("budget"));
    kernel.shutdown();
}

#[test]
fn a_real_authorization_denial_cannot_be_laundered_into_verified_completion() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("must-not-exist");
    let command = format!("printf denied > '{}'", marker.display());
    let mut kernel = start_with(
        dir.path(),
        None,
        vec![
            run(&command),
            text("I created the file"),
            review("accept", "observed", vec!["$last"], ""),
        ],
        json!({}),
        json!({"operations":{"stance":"ask","rules":[]}}),
    );
    input(&mut kernel, "Create a marker only if authorized");
    let events = authorize_once(&mut kernel, false);
    assert!(!marker.exists());
    assert_eq!(asks(&events).len(), 3);
    assert_eq!(replies(&events).len(), 1);
    assert_eq!(
        replies(&events)[0].payload["verification"]["basis"],
        "unverified"
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| e.event_type == ce::TOOL_EXEC_COMPLETED)
            .count(),
        1
    );
    assert!(events
        .iter()
        .any(|e| e.event_type == ce::TOOL_EXEC_COMPLETED && e.payload["status"] == "error"));
    kernel.shutdown();
}
