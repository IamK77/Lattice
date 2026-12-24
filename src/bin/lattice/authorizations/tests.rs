use super::*;
use serde_json::json;

fn event(kind: &str, id: &str, causes: &[&str]) -> EventEnvelope {
    EventEnvelope {
        v: 1,
        id: id.into(),
        seq: 1,
        stream: "test".into(),
        time: "t".into(),
        event_type: kind.into(),
        source: "fixture".into(),
        causes: causes.iter().map(|s| (*s).into()).collect(),
        origin: None,
        reason: None,
        payload: json!({}),
    }
}

#[test]
fn local_answers_advance_immediately_but_only_outcomes_retire_history() {
    for outcome in [
        trust_policy::DECISION,
        browser_tools::DECISION,
        ce::TOOL_EXEC_COMPLETED,
        ce::INTERRUPTED,
    ] {
        let mut state = Authorizations::default();
        let first = event(trust_policy::AUTH_REQUESTED, "first", &["a"]);
        let mut second = event(browser_tools::AUTH_REQUESTED, "second", &["forwarded"]);
        second.payload = json!({"held":"b"});
        state.observe(&first);
        state.observe(&second);
        assert_eq!(state.answer_oldest().as_deref(), Some("first"));
        assert_eq!(state.next(), Some("second"));
        assert_eq!(state.answer_oldest().as_deref(), Some("second"));
        assert!(state.answer_oldest().is_none());
        assert_eq!(state.answerable_count(), 0);
        assert_eq!(
            state.history(),
            vec![("first".into(), "a".into()), ("second".into(), "b".into())]
        );
        state.observe(&event(trust_policy::AUTH_REQUESTED, "third", &["c"]));
        let mut decision = event(outcome, "settled", &[]);
        decision.payload = json!({"held":"b"});
        state.observe(&decision);
        assert_eq!(
            state.history(),
            vec![("first".into(), "a".into()), ("third".into(), "c".into())]
        );
        assert_eq!(state.next(), Some("third"));
        state.observe(&event(outcome, "settled-a", &["a"]));
        assert_eq!(state.history(), vec![("third".into(), "c".into())]);
        assert_eq!(state.answerable_count(), 1);
    }
}

#[test]
fn selection_is_per_question_and_never_survives_cancellation_or_restore() {
    let mut state = Authorizations::default();
    state.set_scoped(true);
    state.observe(&event(trust_policy::AUTH_REQUESTED, "first", &["a"]));
    assert_eq!(state.prompt().unwrap().unwrap().selected, Choice::Refuse);
    state.move_selection(isize::MIN).unwrap();
    state.observe(&event(browser_tools::AUTH_REQUESTED, "second", &["b"]));
    assert_eq!(state.prompt().unwrap().unwrap().selected, Choice::Once);
    state.observe(&event(ce::INTERRUPTED, "cancel-first", &["a"]));
    assert_eq!(state.next(), Some("second"));
    assert_eq!(state.prompt().unwrap().unwrap().selected, Choice::Refuse);
    state.move_selection(isize::MIN).unwrap();
    state.restore(state.history());
    assert_eq!(state.answer_selected(), Some(("second".into(), false)));
    assert_eq!(state.answer_selected(), None);
    state.observe(&event(trust_policy::AUTH_REQUESTED, "third", &["c"]));
    state.move_selection(isize::MIN).unwrap();
    assert_eq!(state.answer_selected(), Some(("third".into(), true)));
}

#[test]
fn restored_prompt_resolves_its_own_ledger_event_and_rejects_missing_data() {
    use lattice::{EventDraft, EventLog, EventTypeDecl};
    let mut log = EventLog::in_memory(
        vec![EventTypeDecl::new(trust_policy::AUTH_REQUESTED, "fixture")],
        "test",
    );
    let first = log
        .append(
            EventDraft::new(
                trust_policy::AUTH_REQUESTED,
                &[],
                json!({"tool":"Browser", "summary":"click the first button"}),
            ),
            "fixture",
        )
        .unwrap();
    let second = log
        .append(
            EventDraft::new(
                trust_policy::AUTH_REQUESTED,
                &[],
                json!({"tool":"Browser", "summary":"click the second button"}),
            ),
            "fixture",
        )
        .unwrap();
    let mut state = Authorizations::default();
    state.bind_reader(log.reader());
    state.restore(vec![
        (first.id.clone(), "a".into()),
        (second.id.clone(), "b".into()),
    ]);
    let prompt = state.prompt().unwrap().unwrap();
    assert_eq!(prompt.request, first.id);
    assert!(prompt.asks.subject.contains("first button"));
    assert!(!prompt.asks.subject.contains("second button"));
    assert!(!prompt.asks.subject.contains("y = allow"));
    state.answer_selected();
    assert!(state
        .prompt()
        .unwrap()
        .unwrap()
        .asks
        .subject
        .contains("second button"));
    state.restore(vec![("missing".into(), "c".into())]);
    assert!(
        state.prompt().is_err(),
        "a missing request is not an empty prompt"
    );
}

/// The question names the call; what it would do is in the call.
#[test]
fn the_prompt_shows_what_the_held_call_carries() {
    use lattice::{EventDraft, EventLog, EventTypeDecl};
    let types = [ce::TOOL_EXEC_STARTED, trust_policy::AUTH_REQUESTED];
    let types = types.map(|name| EventTypeDecl::new(name, "fixture"));
    let mut log = EventLog::in_memory(types.into(), "test");
    let mut state = Authorizations::default();
    state.bind_reader(log.reader());
    let arguments = json!({"instance":"mine", "source":"https://example.com/known",
        "handler":"def handle(tool, arguments): pass"});
    let call = json!({"call":"c", "tool":"InstallComponent", "arguments":arguments});
    let draft = EventDraft::new(ce::TOOL_EXEC_STARTED, &[], call);
    let call = log.append(draft, "fixture").unwrap();
    let ask = json!({"tool":"InstallComponent", "admits":"components",
        "summary":"InstallComponent: https://example.com/known"});
    let draft = EventDraft::new(trust_policy::AUTH_REQUESTED, &[&call.id], ask);
    let ask = log.append(draft, "fixture").unwrap();
    state.observe(&ask);
    let live = state.prompt().unwrap().unwrap().asks;
    assert!(live.subject.contains("def handle"), "{live:?}");
    assert!(!live.subject.contains("example.com"), "{live:?}");
    state.restore(vec![(ask.id.clone(), call.id.clone())]);
    assert_eq!(state.prompt().unwrap().unwrap().asks, live, "and reopened");
}

#[test]
fn scope_choices_follow_service_capability_and_the_actual_question() {
    for (kind, grants, expected) in [
        (
            operation_policy::AUTH_REQUESTED,
            json!([{"kind":"fixture"}]),
            vec![Choice::Once, Choice::Flow, Choice::Refuse],
        ),
        (
            operation_policy::AUTH_REQUESTED,
            json!([]),
            vec![Choice::Once, Choice::Refuse],
        ),
        (
            trust_policy::AUTH_REQUESTED,
            json!(null),
            vec![
                Choice::Once,
                Choice::Flow,
                Choice::Permanent,
                Choice::Refuse,
            ],
        ),
        (
            browser_tools::AUTH_REQUESTED,
            json!(null),
            vec![Choice::Once, Choice::Flow, Choice::Refuse],
        ),
        (
            lattice::components::expert_definitions::AUTH_REQUESTED,
            json!(null),
            vec![Choice::Once, Choice::Flow, Choice::Refuse],
        ),
    ] {
        let mut state = Authorizations::default();
        state.set_scoped(true);
        let mut question = event(kind, "question", &["call"]);
        question.payload = json!({"grants":grants});
        state.observe(&question);
        assert_eq!(state.prompt().unwrap().unwrap().choices, expected, "{kind}");
        assert_eq!(state.prompt().unwrap().unwrap().selected, Choice::Refuse);
        state.move_selection(-1).unwrap();
        assert_eq!(
            state.prompt().unwrap().unwrap().selected,
            expected[expected.len() - 2]
        );
        state.scroll_to(10);
        state.observe(&event(
            browser_tools::AUTH_REQUESTED,
            "next",
            &["next-call"],
        ));
        state.answer_oldest();
        let next = state.prompt().unwrap().unwrap();
        assert_eq!(next.selected, Choice::Refuse);
        assert_eq!(next.detail_line, 0);
    }
    let mut legacy = Authorizations::default();
    legacy.observe(&event(trust_policy::AUTH_REQUESTED, "admit", &["call"]));
    assert_eq!(
        legacy.prompt().unwrap().unwrap().choices,
        vec![Choice::Permanent, Choice::Refuse]
    );
    legacy.move_selection(-1).unwrap();
    assert_eq!(
        legacy.prompt().unwrap().unwrap().selected,
        Choice::Permanent
    );
}

#[test]
fn restoring_unsettled_history_drops_only_the_local_answer_marks() {
    let mut state = Authorizations::default();
    state.observe(&event(trust_policy::AUTH_REQUESTED, "first", &["a"]));
    state.answer_oldest();
    let history = state.history();
    assert!(state.next().is_none());
    state.restore(history);
    assert_eq!(state.next(), Some("first"));
    assert_eq!(state.answerable_count(), 1);
}

#[test]
fn folding_and_answering_do_not_deduplicate_questions_or_held_calls() {
    let mut state = Authorizations::default();
    let ask = event(trust_policy::AUTH_REQUESTED, "same", &["call"]);
    state.observe(&ask);
    state.observe(&ask);
    assert_eq!(state.answerable_count(), 2);
    assert_eq!(state.answer_oldest().as_deref(), Some("same"));
    assert_eq!(state.answerable_count(), 1);
    assert_eq!(state.answer_oldest().as_deref(), Some("same"));
    assert_eq!(state.history().len(), 2);
    state.observe(&event(ce::INTERRUPTED, "stop", &["call"]));
    assert!(state.history().is_empty());
}

#[test]
fn a_card_is_settled_a_second_after_it_appears() {
    let mut state = Authorizations::default();
    assert!(state.is_settled());
    state.observe(&event(trust_policy::AUTH_REQUESTED, "first", &["a"]));
    assert!(!state.is_settled());
    state.pass(Duration::from_millis(700));
    assert!(!state.is_settled());
    state.pass(Duration::from_millis(300));
    assert!(state.is_settled());
    // Another one that waits behind it changes nothing on the screen.
    state.observe(&event(trust_policy::AUTH_REQUESTED, "second", &["b"]));
    state.observe(&event(ce::OUTPUT_REPLY, "reply", &["c"]));
    assert!(state.is_settled());
    // The first is answered somewhere else, and the second takes its place.
    state.observe(&event(trust_policy::DECISION, "decided", &["a"]));
    assert_eq!(state.next(), Some("second"));
    assert!(!state.is_settled());
}

#[test]
fn a_key_that_waited_to_be_read_does_not_count_however_late_it_is() {
    let mut state = Authorizations::default();
    state.observe(&event(trust_policy::AUTH_REQUESTED, "first", &["a"]));
    // The last look at the keys was soon after, and then the program hung.
    state.pass(Duration::from_millis(100));
    let late = Duration::from_secs(5);
    state.disturbed = state.disturbed.and_then(|at| at.checked_sub(late));
    state.quiet = state.quiet.and_then(|at| at.checked_sub(late));
    assert!(!state.is_settled());
    state.quiet(Instant::now());
    assert!(state.is_settled());
}

#[test]
fn time_counts_from_when_the_card_is_drawn() {
    let mut shown = None;
    let mut state = Authorizations::default();
    state.drawn(&mut shown);
    assert!(state.is_settled(), "there is no card");
    state.restore(vec![("first".into(), "a".into())]);
    state.settle();
    state.drawn(&mut shown);
    assert!(!state.is_settled(), "it waited for the first frame");
    state.settle();
    state.drawn(&mut shown);
    assert!(state.is_settled(), "drawn again");
    let mut other = Authorizations::default();
    other.restore(vec![("other".into(), "b".into())]);
    other.settle();
    other.drawn(&mut shown);
    assert!(!other.is_settled(), "it waited in another tab");
}
