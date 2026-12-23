//! What a conversation reads from the prompt cache and what it writes there.
//!
//! The endpoint is the documentation played locally, see [`claude_api`]. The
//! loop, the context gate and the adapter are the real ones.

mod claude_api;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use lattice_core::context_gate;
use serde_json::{json, Value};

use claude_api::chat::{start, Setup};
use claude_api::{calls, calls_at_once, says, Api, Endpoint, Seen, SUMMARY};

fn accepted(api: &Api) -> Vec<Seen> {
    let seen = api.seen("main").into_iter();
    seen.filter(|s| s.refused.is_none()).collect()
}

/// Every request leaves all of itself in the cache, and the next one reads
/// exactly that.
fn assert_grows(seen: &[Seen]) {
    for pair in seen.windows(2) {
        let (before, after) = (pair[0].cache, pair[1].cache);
        assert_eq!(before.rest, 0, "{before:?}");
        assert_eq!(after.read, before.read + before.written, "{after:?}");
        assert!(after.written > 0 && after.rest == 0, "{after:?}");
    }
}

#[test]
fn a_conversation_that_only_grows() {
    let api = Api::start(
        Endpoint::Direct,
        vec![
            calls("a", "look"),
            calls("b", "look").unthought(),
            says("two looks"),
            says("still here"),
        ],
        vec![],
    );
    let mut chat = start(&api, Setup::default());
    chat.say("look twice");
    chat.say("and now?");
    let seen = accepted(&api);
    assert_eq!(seen.len(), 4);
    assert_grows(&seen);
}

/// More results than a marker looks back over.
#[test]
fn many_tool_calls_at_once() {
    let api = Api::start(
        Endpoint::Direct,
        vec![calls_at_once(30, "a", "look"), says("thirty looks")],
        vec![],
    );
    start(&api, Setup::default()).say("look everywhere");
    assert_grows(&accepted(&api));
}

/// Nothing reads what is written behind a message that only one request has.
#[test]
fn a_reminder_sent_only_once() {
    let api = Api::start(
        Endpoint::Direct,
        vec![
            calls("a", "look"),
            says("done, I think"),
            calls("b", "look"),
            calls("c", "finish"),
        ],
        vec![],
    );
    let mut chat = start(
        &api,
        Setup {
            finish: json!({"tools": ["finish"], "require": {"reminder": "Use finish."}}),
            ..Default::default()
        },
    );
    chat.say("go");
    let seen = accepted(&api);
    let reminded = &seen[2];
    assert!(reminded.body.to_string().contains("Use finish."));
    let before = seen[1].cache;
    assert_eq!(reminded.cache.read, before.read + before.written);
    assert_eq!(reminded.cache.written, 0);
    // The reminder is gone again, and with it the thinking that followed it.
    assert_eq!(seen[3].cache.read, reminded.cache.read);
    assert_eq!(seen[3].cache.rest, 0);
}

/// The summary is asked for once, under instructions of its own. After it the
/// system prompt and the tools are still in the cache, and the conversation
/// starts to grow again.
#[test]
fn a_summary() {
    let api = Api::start(
        Endpoint::Direct,
        vec![
            calls("a", "look"),
            calls("b", "look"),
            calls("c", "look").using(900),
            says("three looks"),
            says("still here"),
        ],
        vec![says(SUMMARY)],
    );
    let mut chat = start(
        &api,
        Setup {
            gate: json!({"profile": {"contextWindow": 1000}, "condense": true,
                         "keepRecentParts": 2, "minCondense": 2}),
            ..Default::default()
        },
    );
    chat.say("look three times");
    chat.say("and now?");
    assert_eq!(chat.recorded(context_gate::SUMMARY).len(), 1);
    let summary = &api.seen("condense")[0];
    assert!(summary.marked().is_empty(), "{:?}", summary.marked());

    let seen = accepted(&api);
    assert_eq!(seen.len(), 5);
    assert_grows(&seen[..3]);
    let first = seen[3].cache;
    assert!(first.read > 0 && first.read < seen[0].cache.written);
    assert_grows(&seen[3..]);
}

/// It opens with an excerpt of its parent, which is up to date in every request.
/// Only what is said there changes the excerpt, not the work in between.
#[test]
fn a_side_conversation_while_its_parent_works() {
    let parent_api = Api::start(Endpoint::Direct, vec![says("one"), says("two")], vec![]);
    let mut parent = start(&parent_api, Setup::default());
    parent.say("first question");
    let replies = ["a", "b", "c", "d"].map(says);
    let api = Api::start(Endpoint::Direct, replies.into(), vec![]);
    let foreign = HashMap::from([("parent".to_string(), parent.kernel.log().reader())]);
    let setup = Setup {
        foreign: Arc::new(foreign),
        ..Default::default()
    };
    let mut side = start(&api, setup);
    for question in ["what is going on?", "and now?", "still?"] {
        side.say(question);
        parent.dial(json!({"channel": "something.else"}));
    }
    assert_grows(&accepted(&api));
    parent.say("second question");
    side.say("and what was said?");
    let last = accepted(&api).pop().unwrap();
    assert!(last.body["messages"][0]
        .to_string()
        .contains("second question"));
}

#[test]
fn a_service_that_takes_no_markers_in_the_conversation() {
    for status in [400, 422] {
        let api = Api::start(
            Endpoint::RefusesMarkers(status),
            vec![calls("a", "look"), says("one look"), says("still here")],
            vec![],
        );
        let mut chat = start(&api, Setup::default());
        chat.say("look");
        chat.say("and now?");
        let seen = api.seen("main");
        assert!(seen[0].refused.is_some() && !seen[0].marked().is_empty());
        assert_eq!(seen.len(), 4, "refused once and not again");
        for request in &seen[1..] {
            assert!(request.refused.is_none() && request.marked().is_empty());
            // What the service took before it still gets.
            assert!(request.body["system"][0]["cache_control"].is_object());
        }
        assert!(chat.notes().is_empty(), "{:?}", chat.notes());
    }
}

fn systems(api: &Api) -> Vec<Value> {
    let seen = accepted(api).into_iter();
    seen.map(|s| s.body["system"][0]["text"].clone()).collect()
}

/// Everything after the system prompt is written again when it changes. So a
/// changed one waits until nothing is left in the cache: five minutes after the
/// last request began.
#[test]
fn a_changed_system_prompt_waits_for_the_cache_to_expire() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = dir.path().join("prompt.jsonl");
    let replies = ["one", "two", "three"].map(|text| says(text).measured());
    let api = Api::start(Endpoint::Direct, replies.into(), vec![]);
    say_with(&api, &ledger, "old");
    // The first request read nothing, but it left all of itself in the cache.
    say_with(&api, &ledger, "new");
    age(&ledger);
    say_with(&api, &ledger, "new");
    assert_eq!(systems(&api), ["old", "old", "new"]);
}

/// Whoever corrects a prompt that the service refuses and tries again must not
/// send the refused one.
#[test]
fn a_corrected_system_prompt_does_not_wait() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = dir.path().join("prompt.jsonl");
    let replies = ["one", "two"].map(|text| says(text).measured());
    let api = Api::start(Endpoint::RefusesPrompt("too long"), replies.into(), vec![]);
    say_with(&api, &ledger, "old");
    age(&ledger);
    let refused = say_with(&api, &ledger, "too long");
    assert!(refused["error"].is_object(), "{refused}");
    say_with(&api, &ledger, "corrected");
    assert_eq!(systems(&api), ["old", "corrected"]);
}

/// Go on with the conversation on this ledger under this system prompt.
fn say_with(api: &Api, ledger: &Path, system: &str) -> Value {
    let setup = Setup {
        gate: json!({"system": system, "profile": {"contextWindow": 1_000_000}}),
        ledger: Some(ledger),
        ..Default::default()
    };
    start(api, setup).try_say("go on")
}

/// Let everything on the ledger have happened six minutes earlier.
fn age(ledger: &Path) {
    let text = std::fs::read_to_string(ledger).unwrap();
    let events = text.lines().map(|line| {
        let mut event: Value = serde_json::from_str(line).unwrap();
        let time: jiff::Timestamp = event["time"].as_str().unwrap().parse().unwrap();
        event["time"] = json!((time - jiff::SignedDuration::from_mins(6)).to_string());
        format!("{event}\n")
    });
    std::fs::write(ledger, events.collect::<String>()).unwrap();
}
