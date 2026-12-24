//! What a request says when the model has had all of its rounds of tool calls.
//! The assembly is the one of `lattice -p --max-tool-rounds 2`.
//!
//! OpenAI's guide to its cache wants `tool_choice: none` "instead of removing the
//! tool definitions", read on 2026-12-24:
//! <https://developers.openai.com/api/docs/guides/prompt-caching>.

use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use lattice::preset::{unattended_assembly, Unattended};

use super::*;

const OPENAI: &str = "http://api.openai.com/v1";
/// Lattice has no preset for it.
const GATEWAY: &str = "http://gateway.example/v1";

/// Takes every way to ask for thinking.
const PLAIN: Service = Service {
    switch: true,
    ..ALWAYS_THINKS
};

fn unattended<const ROUNDS: usize>(cfg: &PresetConfig, root: &str) -> StandardAssembly {
    let run = Unattended {
        max_tool_rounds: NonZeroUsize::new(ROUNDS),
        ..Unattended::default()
    };
    unattended_assembly(cfg, root, &run).unwrap()
}

fn limited(service: Service, script: Vec<Reply>, format: &str, base: &str, model: &str) -> Chat {
    let service = service.start(script, vec![]);
    let profile = profile(format, PLAIN.efforts);
    Chat::start_in(service, format, base, model, profile, unattended::<2>)
}

/// A turn that reaches the limit, and one that does not.
fn two_turns() -> Vec<Reply> {
    vec![
        reads("a"),
        reads("b"),
        says("read twice"),
        reads("c"),
        says("and once more"),
    ]
}

fn has_two_turns(chat: &mut Chat) {
    assert_eq!(chat.say("read twice").as_deref(), Ok("read twice"));
    assert_eq!(chat.say("again").as_deref(), Ok("and once more"));
}

/// How a request forbids tools.
fn choice(request: &Seen) -> &Value {
    match request.body.get("generation_config") {
        // Only Google's format has it, and the choice is in there.
        Some(inner) => &inner["tool_choice"],
        None => &request.body["tool_choice"],
    }
}

fn tools(request: &Seen) -> usize {
    request.body["tools"].as_array().map_or(0, Vec::len)
}

/// The tools stay as they are, and one request says that none may be called.
fn is_told(format: &str, base: &str, model: &str, none: Value) {
    if own_home::ran_in_own_home() {
        return;
    }
    let mut chat = limited(PLAIN, two_turns(), format, base, model);
    has_two_turns(&mut chat);
    let seen = chat.seen(false);
    let free = &Value::Null;
    let choices: Vec<_> = seen.iter().map(choice).collect();
    assert_eq!(choices, [free, free, &none, free, free]);
    assert!(tools(&seen[0]) > 1);
    for request in &seen {
        assert_eq!(request.body["tools"], seen[0].body["tools"]);
    }
    assert!(seen.iter().all(|request| {
        request.body.get("generation_config").is_none() || request.body.get("tool_choice").is_none()
    }));
    assert_eq!(chat.notes(), Vec::<String>::new());
}

#[test]
fn openai_is_told_over_responses() {
    is_told("responses", OPENAI, "fixture", json!("none"));
}

#[test]
fn openai_is_told_over_chat() {
    is_told("openai", OPENAI, "fixture", json!("none"));
}

#[test]
fn a_gateway_to_openai_is_told() {
    is_told("responses", GATEWAY, "openai/gpt-6.3-astra", json!("none"));
}

#[test]
fn a_gateway_to_claude_is_told() {
    let none = json!({"type": "none"});
    is_told("anthropic", GATEWAY, "anthropic/claude-opus-5-6", none);
}

#[test]
fn google_is_told() {
    let base = "http://generativelanguage.googleapis.com/v1beta";
    is_told("interactions", base, "fixture", json!("none"));
}

/// The request at the limit has no tools and does not mention them.
fn is_not_told(format: &str, base: &str, model: &str) {
    if own_home::ran_in_own_home() {
        return;
    }
    let mut chat = limited(PLAIN, two_turns(), format, base, model);
    has_two_turns(&mut chat);
    let seen = chat.seen(false);
    let all = tools(&seen[0]);
    let offered: Vec<_> = seen.iter().map(tools).collect();
    assert_eq!(offered, [all, all, 0, all, all]);
    assert!(all > 1);
    assert!(seen.iter().all(|request| choice(request).is_null()));
}

/// Zhipu documents that `auto` is the only choice.
#[test]
fn a_service_that_only_knows_auto_gets_no_tools() {
    is_not_told(
        "openai",
        "http://open.bigmodel.cn/api/paas/v4",
        "claude-fixture",
    );
}

#[test]
fn a_service_that_nothing_is_known_about_gets_no_tools() {
    is_not_told("openai", GATEWAY, "fixture");
}

/// Takes a request only if it says nothing about calling tools.
const REFUSES: Service = Service {
    refuses: |body| {
        let inner = &body["generation_config"]["tool_choice"];
        let told = !(body["tool_choice"].is_null() && inner.is_null());
        told.then_some("bad request")
    },
    ..PLAIN
};

/// A gateway that refuses the word. The answer comes all the same.
fn falls_back(format: &str, model: &str, refusal: u16) {
    if own_home::ran_in_own_home() {
        return;
    }
    let service = Service { refusal, ..REFUSES };
    let mut chat = limited(service, two_turns(), format, GATEWAY, model);
    has_two_turns(&mut chat);
    let seen = chat.seen(false);
    let refused: Vec<_> = seen.iter().map(|request| request.refused).collect();
    assert_eq!(refused, [false, false, true, false, false, false]);
    let all = tools(&seen[0]);
    let offered: Vec<_> = seen.iter().map(tools).collect();
    assert_eq!(offered, [all, all, all, 0, all, all]);
    assert_eq!(chat.notes(), Vec::<String>::new());
}

#[test]
fn a_gateway_that_refuses_the_word_over_responses() {
    falls_back("responses", "gpt-fixture", 422);
}

/// As OpenRouter does when nobody behind it takes the word.
#[test]
fn a_gateway_that_refuses_the_word_over_chat() {
    falls_back("openai", "claude-fixture", 404);
}

#[test]
fn a_gateway_that_refuses_the_word_over_messages() {
    falls_back("anthropic", "claude-fixture", 400);
}

#[test]
fn a_gateway_that_refuses_the_word_over_interactions() {
    falls_back("interactions", "fixture", 400);
}

/// A gateway that reports the refusal as a failure of its own, which looks like
/// an outage: after two of them, the request goes out without the tools. All that
/// Lattice says about the system prompt stays as it is.
fn gets_through(format: &str, model: &str) {
    if own_home::ran_in_own_home() {
        return;
    }
    let service = Service {
        refusal: 500,
        ..REFUSES
    };
    let mut script = two_turns();
    script.truncate(3);
    script.extend([reads("c"), reads("d"), says("and once more")]);
    script.push(says("done"));
    let mut chat = limited(service, script, format, GATEWAY, model);
    has_two_turns(&mut chat);
    assert_eq!(chat.say("and now?").as_deref(), Ok("done"));
    let seen = chat.seen(false);
    let refused: Vec<_> = seen.iter().map(|request| request.refused).collect();
    let turn = [false, false, true, true, false];
    assert_eq!(refused, [&turn[..], &turn, &[false]].concat());
    for request in [&seen[4], &seen[9]] {
        assert_eq!(tools(request), 0);
        assert!(choice(request).is_null());
    }
    let system = |request: &Seen| {
        let body = &request.body;
        let mut first = [&body["input"][0], &body["messages"][0]].into_iter();
        let first = first.find(|item| item["role"] == "developer" || item["role"] == "system");
        json!([body["instructions"], body["system"], first])
    };
    let asked = system(&seen[0]);
    assert!(asked.to_string().contains("Lattice"), "{asked}");
    assert!(seen.iter().all(|request| system(request) == asked));
}

#[test]
fn a_gateway_that_fails_at_the_word_over_responses() {
    gets_through("responses", "gpt-fixture");
}

#[test]
fn a_gateway_that_fails_at_the_word_over_chat() {
    gets_through("openai", "gpt-fixture");
}

#[test]
fn a_gateway_that_fails_at_the_word_over_messages() {
    gets_through("anthropic", "claude-fixture");
}

/// A gateway that hides two refusals like that: the one of the word, and the one
/// of the system prompt at the front of the input.
#[test]
fn a_gateway_that_fails_at_the_system_prompt_as_well() {
    if own_home::ran_in_own_home() {
        return;
    }
    let service = Service {
        refuses: |body| {
            let developer = body["input"][0]["role"] == "developer";
            let told = developer || !body["tool_choice"].is_null();
            told.then_some("internal error")
        },
        refusal: 500,
        ..PLAIN
    };
    let service = service.start(vec![reads("a"), says("read once")], vec![]);
    let profile = profile("responses", PLAIN.efforts);
    let one = unattended::<1>;
    let mut chat = Chat::start_in(service, "responses", GATEWAY, "gpt-fixture", profile, one);
    assert_eq!(chat.say("read once").as_deref(), Ok("read once"));
    let seen = chat.seen(false);
    let last = seen.last().unwrap();
    assert!(tools(last) == 0 && last.body["instructions"].is_string());
    // Two with each form of the system prompt, then the same without the tools.
    assert_eq!(seen.len(), 3 + 3 + 3);
}

/// OpenAI documents the word, so an outage there is nothing but an outage.
#[test]
fn an_outage_at_openai_does_not_cost_the_tools() {
    if own_home::ran_in_own_home() {
        return;
    }
    static FAILURES: AtomicUsize = AtomicUsize::new(0);
    let service = Service {
        refuses: |body| {
            let down = !body["tool_choice"].is_null() && FAILURES.fetch_add(1, SeqCst) < 3;
            down.then_some("overloaded")
        },
        refusal: 503,
        ..PLAIN
    };
    let mut chat = limited(service, two_turns(), "openai", OPENAI, "fixture");
    has_two_turns(&mut chat);
    let seen = chat.seen(false);
    let refused: Vec<_> = seen.iter().map(|request| request.refused).collect();
    let (no, yes) = (false, true);
    assert_eq!(refused, [no, no, yes, yes, yes, no, no, no]);
    let all = tools(&seen[0]);
    assert!(seen.iter().all(|request| tools(request) == all));
}

/// A gateway that drops the word. The model calls another tool, which is not run,
/// and the word is not used again.
fn is_asked_again(format: &str, model: &str) {
    if own_home::ran_in_own_home() {
        return;
    }
    let script = vec![
        reads("a"),
        reads("b"),
        reads("one too many"),
        says("read twice"),
        reads("c"),
        reads("d"),
        says("and once more"),
    ];
    let mut chat = limited(PLAIN, script, format, GATEWAY, model);
    has_two_turns(&mut chat);
    let seen = chat.seen(false);
    let all = tools(&seen[0]);
    let offered: Vec<_> = seen.iter().map(tools).collect();
    assert_eq!(offered, [all, all, all, 0, all, all, 0]);
    assert!(!choice(&seen[2]).is_null() && choice(&seen[3]).is_null());

    let events = chat.kernel.log().replay(1).unwrap();
    let of = |kind: &str| events.iter().filter(|e| e.event_type == kind).count();
    assert_eq!(of(ce::TOOL_EXEC_COMPLETED), 4);
    assert_eq!(
        of(ce::MODEL_CALL_COMPLETED),
        6,
        "one answer to each request"
    );
    let notes = chat.notes();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].contains("asking again without the tools"),
        "{notes:?}"
    );
}

#[test]
fn a_gateway_that_drops_the_word_over_responses() {
    is_asked_again("responses", "gpt-fixture");
}

#[test]
fn a_gateway_that_drops_the_word_over_chat() {
    is_asked_again("openai", "gpt-fixture");
}

#[test]
fn a_gateway_that_drops_the_word_over_messages() {
    is_asked_again("anthropic", "claude-fixture");
}

#[test]
fn a_gateway_that_drops_the_word_over_interactions() {
    is_asked_again("interactions", "fixture");
}

/// Refuses the first request at the limit, whatever it says about tools.
const FLAGS: Service = Service {
    refuses: |body| {
        let sent = body.to_string();
        let flagged = sent.contains("result of b") && !sent.contains("SECOND TURN");
        flagged.then(|| match body["tool_choice"].is_null() {
            true => "it was flagged twice",
            false => "it was flagged",
        })
    },
    ..PLAIN
};

/// A refusal that has nothing to do with tools is reported, with what came of
/// the second attempt. It proves nothing about the word, so that is used again.
fn has_both_reasons(format: &str) {
    if own_home::ran_in_own_home() {
        return;
    }
    let script = vec![
        reads_file("a", "notes.txt"),
        reads_file("b", "last.txt"),
        reads("c"),
        reads("d"),
        says("and once more"),
    ];
    let mut chat = limited(FLAGS, script, format, OPENAI, "fixture");
    std::fs::write(chat._dir.path().join("last.txt"), "result of b\n").unwrap();
    let error = chat.say("read twice").unwrap_err();
    let first = error.find("400: it was flagged\\n");
    let second = error.find("Without the tools: ");
    assert!(first.is_some() && first < second, "{error}");
    assert!(error.contains("it was flagged twice"), "{error}");
    assert_eq!(chat.say("SECOND TURN").as_deref(), Ok("and once more"));
    let seen = chat.seen(false);
    let refused: Vec<_> = seen.iter().map(|request| request.refused).collect();
    let no = false;
    assert_eq!(refused, [no, no, true, true, no, no, no]);
    let (free, none) = (&Value::Null, &json!("none"));
    let choices: Vec<_> = seen.iter().map(choice).collect();
    assert_eq!(choices, [free, free, none, free, free, free, none]);
}

#[test]
fn a_refusal_for_another_reason_is_reported_over_responses() {
    has_both_reasons("responses");
}

#[test]
fn a_refusal_for_another_reason_is_reported_over_chat() {
    has_both_reasons("openai");
}

/// What is no refusal does not lead to a second attempt.
#[test]
fn a_wrong_key_is_reported_at_once() {
    if own_home::ran_in_own_home() {
        return;
    }
    let service = Service {
        refusal: 401,
        ..FLAGS
    };
    let script = vec![
        reads_file("a", "notes.txt"),
        reads_file("b", "last.txt"),
        says("unused"),
    ];
    let mut chat = limited(service, script, "openai", OPENAI, "fixture");
    std::fs::write(chat._dir.path().join("last.txt"), "result of b\n").unwrap();
    let error = chat.say("read twice").unwrap_err();
    assert!(!error.contains("Without the tools"), "{error}");
    assert_eq!(chat.seen(false).len(), 3);
}
