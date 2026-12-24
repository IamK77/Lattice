//! Where the system prompt is in a Responses request. What OpenAI's cache can
//! reach goes by its guide, read on 2026-12-24:
//! <https://developers.openai.com/api/docs/guides/prompt-caching#how-prefix-matching-works>.

use super::*;

const OPENAI: &str = "http://api.openai.com/v1";
/// Lattice has no preset for it.
const GATEWAY: &str = "http://gateway.example/v1";

/// Like `gpt-6.3-astra`, which cannot stop thinking.
const ASTRA: Service = Service {
    efforts: &["low", "medium", "high", "xhigh", "max"],
    default: "low",
    ..ALWAYS_THINKS
};

fn sealed() -> Reply {
    Reply {
        sealed: true,
        ..says("")
    }
}

/// The pieces of a request in the order in which these models get them: from
/// GPT-6.2 on, `instructions` come last.
fn pieces(request: &Seen) -> Vec<String> {
    let body = &request.body;
    let mut pieces = vec![body["tools"].to_string()];
    let input = body["input"].as_array().unwrap();
    pieces.extend(input.iter().map(|item| match item["role"].as_str() {
        Some("developer") => item["content"][0]["text"].as_str().unwrap().to_string(),
        _ => item.to_string(),
    }));
    pieces.extend(body["instructions"].as_str().map(str::to_string));
    pieces
}

/// What the model has to read anew: all from the first piece on that differs
/// from every earlier request.
fn read_anew(earlier: &[Seen], request: &Seen) -> Vec<String> {
    let mut pieces = pieces(request);
    let same = earlier.iter().map(|one| {
        let one = self::pieces(one);
        let both = one.iter().zip(&pieces);
        both.take_while(|(a, b)| a == b).count()
    });
    let same = same.max().unwrap_or(0);
    pieces.split_off(same)
}

fn four_reads_and_a_summary() -> (Vec<Reply>, Vec<Reply>) {
    let main = vec![
        reads("a"),
        reads("b"),
        reads("c"),
        reads("d").at(930_000),
        says("read four times"),
        says("and once more"),
    ];
    (main, vec![sealed()])
}

/// Two turns with a compaction in the first one. All requests in their order.
fn conversation(service: Service, base: &str) -> Vec<Seen> {
    let (main, summaries) = four_reads_and_a_summary();
    let service = service.start(main, summaries);
    let mut chat = Chat::start(service, "responses", base, "gpt-6.3-astra", Value::Null);
    let reply = chat.say("read the notes");
    assert_eq!(reply.as_deref(), Ok("read four times"));
    assert_eq!(chat.summaries(), 1);
    assert_eq!(chat.say("again").as_deref(), Ok("and once more"));
    let seen = chat.seen.lock().unwrap();
    seen.clone()
}

fn system(request: &Seen) -> &str {
    let given = request.body["instructions"].as_str();
    given.or_else(|| at_the_front(request)).unwrap()
}

/// The text of a system prompt at the front of the input.
fn at_the_front(request: &Seen) -> Option<&str> {
    let first = &request.body["input"][0];
    if first["role"] != "developer" {
        return None;
    }
    assert_eq!(first["content"].as_array().map(Vec::len), Some(1));
    first["content"][0]["text"].as_str()
}

#[test]
fn openai_reads_the_system_prompt_from_its_cache() {
    if own_home::ran_in_own_home() {
        return;
    }
    let seen = conversation(ASTRA, OPENAI);
    assert_eq!(seen.len(), 7);
    let system = system(&seen[0]);
    assert!(system.contains("Lattice"), "{system}");
    for (at, request) in seen.iter().enumerate().skip(1) {
        let anew = read_anew(&seen[..at], request);
        let again = anew.iter().any(|piece| piece.contains(system));
        assert!(!again, "request {at} pays for the system prompt again");
        // As far as the cache goes by tools and input, the compaction reads all
        // but the wish to compact from it.
        if request.summary {
            assert_eq!(anew, [json!({"type": "compaction_trigger"}).to_string()]);
        }
    }
    for request in &seen {
        assert!(!request.refused);
        assert!(request.body.get("instructions").is_none());
        assert_eq!(at_the_front(request), Some(system));
    }
}

/// It is refused once by the model of the conversation and once by the one that
/// compacts, which is another component.
fn falls_back(refuses: fn(&Value) -> Option<&'static str>) {
    if own_home::ran_in_own_home() {
        return;
    }
    let seen = conversation(Service { refuses, ..ASTRA }, GATEWAY);
    let refused: Vec<_> = seen.iter().filter(|request| request.refused).collect();
    let by: Vec<_> = refused.iter().map(|request| request.summary).collect();
    assert_eq!(by, [false, true]);
    let system = at_the_front(refused[0]).expect("the new form comes first");
    for request in seen.iter().filter(|request| !request.refused) {
        assert_eq!(request.body["instructions"], system);
        assert_ne!(request.body["input"][0]["role"], "developer");
    }
}

#[test]
fn a_gateway_that_does_not_know_the_role_gets_instructions() {
    falls_back(|body| {
        let input = body["input"].as_array().unwrap();
        let known = !input.iter().any(|item| item["role"] == "developer");
        (!known).then_some(
            "Invalid value: 'developer'. Supported values are: 'user', 'assistant', 'system'.",
        )
    });
}

#[test]
fn a_gateway_that_insists_on_instructions_gets_them() {
    falls_back(|body| {
        let given = body["instructions"].is_string();
        (!given).then_some("Bad Request")
    });
}

/// The forms of all requests, `n`ew or `o`ld, in upper case if refused. First
/// those of the conversation, then those of the compaction.
fn forms(seen: &[Seen]) -> [String; 2] {
    [false, true].map(|summary| {
        let seen = seen.iter().filter(|request| request.summary == summary);
        let forms = seen.map(|request| {
            let old = request.body["instructions"].is_string();
            assert_ne!(old, at_the_front(request).is_some(), "it is there once");
            match (old, request.refused) {
                (false, false) => 'n',
                (false, true) => 'N',
                (true, false) => 'o',
                (true, true) => 'O',
            }
        });
        forms.collect()
    })
}

/// Some gateways turn every refusal of the service behind them into this.
#[test]
fn a_gateway_that_calls_the_refusal_an_error_of_its_own_gets_instructions() {
    if own_home::ran_in_own_home() {
        return;
    }
    let service = Service {
        refuses: |body| {
            let known = body["instructions"].is_string();
            (!known).then_some("Upstream request failed")
        },
        refusal: 502,
        ..ASTRA
    };
    // After two answers that came in the old form only, it is asked in no other.
    let [main, summary] = forms(&conversation(service, GATEWAY));
    assert_eq!((&*main, &*summary), ("NNoNNooooo", "NNo"));
}

/// The first requests of the process that the service has no time for.
static BUSY: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

fn after_an_outage_of(requests: isize, base: &str) -> String {
    use std::sync::atomic::Ordering::SeqCst;
    BUSY.store(requests, SeqCst);
    let service = Service {
        refuses: |_| {
            let busy = BUSY.fetch_sub(1, SeqCst) > 0;
            busy.then_some("Service Unavailable")
        },
        refusal: 503,
        ..ASTRA
    };
    let service = service.start(vec![says("one"), says("two"), says("three")], vec![]);
    let mut chat = Chat::start(service, "responses", base, "gpt-6.3-astra", Value::Null);
    for (text, answer) in [("a", "one"), ("b", "two"), ("c", "three")] {
        assert_eq!(chat.say(text).as_deref(), Ok(answer));
    }
    let seen = chat.seen.lock().unwrap().clone();
    forms(&seen)[0].clone()
}

#[test]
fn an_outage_does_not_change_the_form() {
    if own_home::ran_in_own_home() {
        return;
    }
    assert_eq!(after_an_outage_of(4, GATEWAY), "NNONnnn");
}

/// The old form gets through by chance, and the next request shows it.
#[test]
fn an_outage_that_ends_with_the_old_form_does_not_change_it_either() {
    if own_home::ran_in_own_home() {
        return;
    }
    assert_eq!(after_an_outage_of(2, GATEWAY), "NNonn");
}

/// It documents the new form. The old one would only cost the cache, and at a
/// compaction that is the whole conversation.
#[test]
fn openai_itself_is_never_asked_in_the_old_form() {
    if own_home::ran_in_own_home() {
        return;
    }
    assert_eq!(after_an_outage_of(2, OPENAI), "NNnnn");
}

fn answers_with(answers: Vec<Reply>, refuses: fn(&Value) -> Option<&'static str>) -> Chat {
    let service = Service { refuses, ..ASTRA }.start(answers, vec![]);
    Chat::start(service, "responses", GATEWAY, "gpt-6.3-astra", Value::Null)
}

/// Its answer to the first message shows that the form is not the reason.
#[test]
fn a_refusal_after_an_answer_is_reported_at_once() {
    if own_home::ran_in_own_home() {
        return;
    }
    let mut chat = answers_with(vec![says("hello"), says("never")], |body| {
        let long = body["input"].as_array().unwrap().len() > 2;
        long.then_some("The role is right, but the input is too long")
    });
    assert_eq!(chat.say("hi").as_deref(), Ok("hello"));
    let ended = chat.say("hi again").unwrap_err();
    assert!(ended.contains("too long"), "{ended}");
    assert!(!ended.contains("`instructions`"), "{ended}");
    assert_eq!(chat.seen(false).len(), 2);
}

/// With the first message, nobody can tell. The old form gets its chance, and
/// nothing is concluded when that fails too.
#[test]
fn what_is_refused_in_both_forms_is_reported_with_both_reasons() {
    if own_home::ran_in_own_home() {
        return;
    }
    let mut chat = answers_with(vec![says("never")], |body| {
        Some(match body["instructions"].is_string() {
            true => "Unsupported parameter: instructions",
            false => "Bad Request",
        })
    });
    for _ in 0..2 {
        let ended = chat.say("hi").unwrap_err();
        let (first, second) = ended.split_once("With the system prompt in").unwrap();
        assert!(first.contains("Bad Request"), "{ended}");
        assert!(second.contains("Unsupported parameter"), "{ended}");
    }
    let forms = chat.seen(false);
    let forms = forms.iter().map(|one| one.body["instructions"].is_string());
    assert_eq!(forms.collect::<Vec<_>>(), [false, true, false, true]);
}

#[test]
fn a_reason_that_is_the_same_in_both_forms_is_said_once() {
    if own_home::ran_in_own_home() {
        return;
    }
    let mut chat = answers_with(vec![says("never")], |_| Some("no such model"));
    let ended = chat.say("hi").unwrap_err();
    assert_eq!(ended.matches("no such model").count(), 1, "{ended}");
    assert!(!ended.contains("`instructions`"), "{ended}");
}
