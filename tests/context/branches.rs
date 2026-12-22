//! What a branch inherits from the history it shares: summaries, a pause after a
//! failed compaction, and saved state. And what it must not see: anything a
//! sibling or the parent recorded after the branch point.
use super::*;
use lattice::{EventEnvelope, EventLog};
use std::path::{Path, PathBuf};

struct Place(tempfile::TempDir);
impl Place {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn at(&self, name: &str) -> PathBuf {
        self.0.path().join(format!("{name}.ledger"))
    }
    /// Start a branch of a stream that may be running.
    fn fork(&self, from: &str, through: u64, to: &str) {
        EventLog::fork(&self.at(from), through, &self.at(to), to).unwrap();
    }
}

/// Every answer reports this much context; 500 is where compaction starts.
fn answers(tokens: [u64; 4]) -> Value {
    let answer = |tokens| json!({"status":"ok","text":"noted","usage":{"input_tokens":tokens}});
    json!({ "script": tokens.map(answer) })
}

fn summaries(facts: &str) -> Value {
    json!({"script":[{"status":"ok","text":GOOD_SUMMARY.replace("result 11", facts)}]})
}

fn run(place: &Place, name: &str, compactor: Value, main: Value) -> Kernel {
    let gate = json!({
        "profile":{"contextWindow":1000,"usageFields":{"input":"input_tokens"}},
        "ratio":0.5,"condense":true,"keepRecentParts":1,"minCondense":1
    });
    condensing_kernel_with(compactor, main, gate, false, Some(&place.at(name)))
}

fn end(kernel: &Kernel) -> u64 {
    kernel.log().len() as u64
}

/// Compactions this stream itself asked for.
fn own_compactions(kernel: &Kernel) -> usize {
    let events = kernel.log().replay(1).unwrap();
    let own = events
        .iter()
        .filter(|event| event.stream == kernel.log().stream());
    own.filter(|event| {
        event.event_type == ce::MODEL_CALL_STARTED
            && event.payload["purpose"] == context_gate::CONDENSE_PURPOSE
    })
    .count()
}

/// What the main model was sent last.
fn material(kernel: &Kernel) -> Vec<Value> {
    let sent = kernel.log().find_back(|event| {
        event.event_type == ce::MODEL_CALL_STARTED
            && event.source == "gate"
            && event.payload["purpose"].is_null()
    });
    let sent: EventEnvelope = sent.unwrap().unwrap();
    sent.payload["input"]["parts"].as_array().unwrap().clone()
}

/// The texts of the summaries in it.
fn digests(parts: &[Value]) -> Vec<&str> {
    parts
        .iter()
        .filter_map(|part| part["digest"]["text"].as_str())
        .collect()
}

fn saved_state(root: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path());
    let saved = entries.filter(|path| {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        name.starts_with("checkpoint-")
    });
    saved.collect()
}

fn forget_saved_state(root: &Path) -> usize {
    let saved = saved_state(root).into_iter();
    saved
        .map(|path| std::fs::remove_file(path).unwrap())
        .count()
}

/// Start it again. It saves its state then, with everything up to here.
fn restart(kernel: Kernel, place: &Place, name: &str, main: Value) -> Kernel {
    let end = end(&kernel);
    kernel.shutdown();
    let mut kernel = run(place, name, json!({"script":[]}), main);
    say(&mut kernel, "again");
    let saved = saved_state(&place.at(name)).into_iter().any(|path| {
        let saved: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let of_gate = saved["data"]["consumer"] == "context-gate-observations";
        of_gate && saved["data"]["through"].as_u64().unwrap() >= end
    });
    assert!(saved, "precondition: the gate saved its state");
    kernel
}

#[test]
fn a_summary_from_the_shared_history_is_used_and_not_paid_for_again() {
    let place = Place::new();
    let mut parent = run(
        &place,
        "parent",
        summaries("shared"),
        answers([900, 100, 100, 100]),
    );
    say(&mut parent, "first");
    say(&mut parent, "second");
    assert_eq!(
        own_compactions(&parent),
        1,
        "precondition: it was compacted"
    );
    let mut parent = restart(parent, &place, "parent", answers([100; 4]));
    let through = end(&parent);
    // One branch finds the state that the parent saved, the other finds none.
    place.fork("parent", through, "warm");
    let mut warm = run(&place, "warm", json!({"script":[]}), answers([100; 4]));
    say(&mut warm, "third");
    say(&mut parent, "elsewhere");
    parent.shutdown();
    assert!(forget_saved_state(&place.at("parent")) > 0);
    place.fork("parent", through, "cold");
    let mut cold = run(&place, "cold", json!({"script":[]}), answers([100; 4]));
    say(&mut cold, "third");
    for branch in [&warm, &cold] {
        assert_eq!(own_compactions(branch), 0);
        let parts = material(branch);
        let digests = digests(&parts);
        assert_eq!(digests.len(), 1);
        assert!(digests[0].contains("Facts: shared"), "{digests:?}");
    }
    // Apart from the new message, which each recorded itself.
    let shared = |kernel: &Kernel| {
        let mut parts = material(kernel);
        parts.pop();
        parts
    };
    assert_eq!(shared(&warm), shared(&cold));

    // The same after a restart, from their own saved state and without it.
    let before = [&warm, &cold].map(shared);
    warm.shutdown();
    cold.shutdown();
    assert!(forget_saved_state(&place.at("cold")) > 0);
    for (name, before) in ["warm", "cold"].into_iter().zip(before) {
        let mut branch = run(&place, name, json!({"script":[]}), answers([100; 4]));
        say(&mut branch, "fourth");
        assert_eq!(material(&branch)[..before.len()], before);
        assert_eq!(own_compactions(&branch), 0);
        branch.shutdown();
    }
}

#[test]
fn a_summary_of_a_sibling_is_never_seen() {
    let place = Place::new();
    let mut parent = run(&place, "parent", summaries("parent"), answers([900; 4]));
    say(&mut parent, "first");
    let through = end(&parent);
    place.fork("parent", through, "a");
    place.fork("parent", through, "b");
    // The parent is ahead when the branches are opened.
    say(&mut parent, "second");
    assert!(digests(&material(&parent))[0].contains("Facts: parent"));
    let mut a = run(&place, "a", summaries("from a"), answers([100; 4]));
    let mut b = run(&place, "b", summaries("from b"), answers([100; 4]));
    for (kernel, facts) in [(&mut a, "from a"), (&mut b, "from b")] {
        say(kernel, "second");
        assert_eq!(own_compactions(kernel), 1);
        let parts = material(kernel);
        let digests = digests(&parts);
        assert_eq!(digests.len(), 1);
        assert!(
            digests[0].contains(&format!("Facts: {facts}")),
            "{digests:?}"
        );
    }
}

#[test]
fn a_pause_after_a_failed_compaction_is_inherited_and_ends_in_each_alone() {
    let place = Place::new();
    let failing = json!({"script":[{"status":"error","error":{
        "code":"provider.bad_response","message":"rejected","blame":"provider"
    }}]});
    let mut parent = run(&place, "parent", failing, answers([900; 4]));
    say(&mut parent, "first");
    let before = end(&parent);
    say(&mut parent, "second");
    assert_eq!(own_compactions(&parent), 1, "precondition: it failed");
    let mut parent = restart(parent, &place, "parent", answers([900; 4]));
    place.fork("parent", end(&parent), "after");
    place.fork("parent", before, "before");
    let mut after = run(&place, "after", summaries("after"), answers([900; 4]));
    say(&mut after, "third");
    assert_eq!(own_compactions(&after), 0, "still paused");
    let mut earlier = run(&place, "before", summaries("before"), answers([900; 4]));
    say(&mut earlier, "third");
    assert_eq!(own_compactions(&earlier), 1, "nothing had failed yet");
    // Changing the model ends the pause here, not in the parent.
    let change = json!({"channel":context_gate::MODEL_CHANNEL,"model":"repaired"});
    after
        .injector("ui")
        .emit("answer", EventDraft::new(ce::EXTERNAL_INPUT, &[], change));
    after.run_until_quiescent().unwrap();
    say(&mut after, "fourth");
    assert_eq!(own_compactions(&after), 1);
    say(&mut parent, "third");
    assert_eq!(own_compactions(&parent), 1);
}

#[test]
fn a_branch_from_the_middle_of_a_compaction_has_its_summary_or_makes_its_own() {
    let place = Place::new();
    let mut parent = run(
        &place,
        "parent",
        summaries("shared"),
        answers([900, 100, 100, 100]),
    );
    say(&mut parent, "first");
    let before = end(&parent);
    say(&mut parent, "second");
    let mut shared = Vec::new();
    for through in before..=end(&parent) {
        let name = format!("from-{through}");
        place.fork("parent", through, &name);
        let mut branch = run(&place, &name, summaries("own"), answers([100; 4]));
        say(&mut branch, "third");
        let parts = material(&branch);
        let digests = digests(&parts);
        assert_eq!(digests.len(), 1, "from event {through}");
        shared.push(digests[0].contains("Facts: shared"));
        assert_eq!(
            own_compactions(&branch),
            usize::from(!shared[shared.len() - 1])
        );
        branch.shutdown();
    }
    // Never back to its own once the shared one is there.
    assert!(
        shared.is_sorted() && !shared[0] && shared[shared.len() - 1],
        "{shared:?}"
    );
}
