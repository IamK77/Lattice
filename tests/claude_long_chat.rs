//! A long conversation with a Claude model, in the product as it starts with
//! nothing but a model chosen: the standard assembly and the default thinking.
//!
//! The endpoint is the documentation played locally, see [`claude_api`]. It is
//! not evidence of what the real one does beyond what is written there.

#[path = "../crates/lattice-core/tests/claude_api/mod.rs"]
mod claude_api;
#[path = "common/own_home.rs"]
mod own_home;

use lattice::components::context_gate;
use lattice::core_events as ce;
use lattice::preset::{standard, PresetConfig};
use lattice::{EventDraft, Kernel, KernelOptions};
use serde_json::{json, Value};

use claude_api::{blocks, calls, says, Api, Endpoint, SUMMARY};

const KEY: &str = "LATTICE_CLAUDE_LONG_CHAT_TEST_KEY";

fn say(kernel: &mut Kernel, text: &str) -> Value {
    kernel.injector("ui").emit(
        "user",
        EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": text})),
    );
    kernel.run_until_quiescent().unwrap();
    let events = kernel.log().replay(1).unwrap();
    let reply = events.iter().rfind(|e| e.event_type == ce::OUTPUT_REPLY);
    let reply = reply.expect("the turn ended").payload.clone();
    assert!(reply["error"].is_null(), "the turn failed: {reply}");
    reply["text"].clone()
}

#[test]
fn a_long_conversation_is_summarized_and_goes_on() {
    if own_home::ran_in_own_home() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("notes.txt"), "the notes").unwrap();
    let read = |id| calls(id, "Read").with(json!({"path": "notes.txt"}));
    let api = Api::start(
        Endpoint::AlwaysThinks,
        vec![
            read("a"),
            read("b").unthought(),
            read("c"),
            // Almost all of the input comes from the cache, as it does in any
            // long conversation, and there is hardly room for more.
            read("d").using(500).cached(930_000),
            says("read four times"),
            read("e").unthought(),
            says("and once more"),
        ],
        vec![says(SUMMARY)],
    );
    for (name, value) in [
        (KEY, "synthetic"),
        ("LATTICE_ADAPTER", "anthropic"),
        ("LATTICE_MODEL", "claude-opus-5-6"),
        ("LATTICE_BASE_URL", &format!("{}/main", api.base)),
        ("LATTICE_API_KEY_ENV", KEY),
        ("LATTICE_WORKSPACE", dir.path().to_str().unwrap()),
    ] {
        std::env::set_var(name, value);
    }
    let cfg = PresetConfig::from_env();
    assert_eq!(cfg.thinking, Some(json!("high")), "the default");
    assert_eq!(cfg.context_window, 1_000_000);
    let (registry, mut factories, assembly) = standard(&cfg).unwrap();
    let options = KernelOptions::default();
    let mut kernel = Kernel::start(&assembly, &registry, &mut factories, options).unwrap();

    assert_eq!(say(&mut kernel, "read the notes"), "read four times");
    let events = kernel.log().replay(1).unwrap();
    let summaries: Vec<_> = events
        .iter()
        .filter(|e| e.event_type == context_gate::SUMMARY)
        .collect();
    assert_eq!(summaries.len(), 1, "a summary was written and accepted");
    assert_eq!(say(&mut kernel, "again"), "and once more");
    kernel.shutdown();

    // The conversation goes on from the summary, not from everything again.
    let last = api.seen("main").pop().unwrap();
    let text = json!(blocks(&last.body)).to_string();
    assert!(text.contains("Done: looked twice"));
    assert!(!text.contains("\"id\":\"a\"") && text.contains("\"id\":\"e\""));
    // Each kind of refusal was met once and not again.
    for path in ["main", "condense"] {
        let refusals: Vec<_> = api
            .seen(path)
            .into_iter()
            .filter_map(|s| s.refused)
            .collect();
        for (at, refusal) in refusals.iter().enumerate() {
            let kind = refusal.rsplit(':').next();
            assert!(
                refusals[..at].iter().all(|r| r.rsplit(':').next() != kind),
                "{refusals:?}"
            );
        }
    }
}
