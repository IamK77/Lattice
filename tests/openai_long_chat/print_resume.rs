//! `lattice -p` goes on with a conversation whose compaction failed. Nobody can
//! enter `/compact` there, so every run asks for it once.

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

use super::*;

/// The service does not compact while this is set.
static REFUSES: AtomicBool = AtomicBool::new(true);

const WHY: &str = "no compaction today";

/// By what the one ends with and the other begins with.
fn refuses(body: &Value) -> Option<&'static str> {
    let asked = body["input"].as_array().and_then(|input| input.last());
    let asked = asked.is_some_and(|item| item["type"] == "compaction_trigger")
        || body["messages"][0].to_string().contains("You condense");
    (asked && REFUSES.load(SeqCst)).then_some(WHY)
}

struct Script {
    service: Played,
    dir: tempfile::TempDir,
    format: &'static str,
    base: &'static str,
}

struct Ran {
    code: Option<i32>,
    result: Value,
    told: String,
}

impl Script {
    /// Its first run reads four times, which fills the window of 1M tokens.
    fn new(format: &'static str, base: &'static str, then: Vec<Reply>, summary: Reply) -> Self {
        let mut main = vec![reads("a"), reads("b"), reads("c"), reads("d").at(930_000)];
        main.extend(then);
        let service = Service {
            refuses,
            ..ALWAYS_THINKS
        };
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("notes.txt"), "the notes").unwrap();
        Self {
            service: service.start(main, vec![summary]),
            dir,
            format,
            base,
        }
    }

    fn run(&self, task: &str, resume: Option<&str>, window: u64) -> Ran {
        let mut profile = profile(self.format, ALWAYS_THINKS.efforts);
        profile["contextWindow"] = json!(window);
        let entry = json!({"adapter": self.format, "model": "fixture", "baseUrl": self.base,
            "apiKeyEnv": KEY, "profile": profile});
        let models = std::path::Path::new(&std::env::var_os("HOME").unwrap()).join("models.json");
        std::fs::write(&models, json!({"models": {"fixture": entry}}).to_string()).unwrap();
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_lattice"));
        command.args(["-p", task, "--output", "json"]);
        command.args(resume.into_iter().flat_map(|name| ["--resume", name]));
        let ran = command
            .current_dir(self.dir.path())
            .env("http_proxy", &self.service.address)
            .env(KEY, "synthetic")
            .env("LATTICE_MODELS", models)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let told = String::from_utf8(ran.stderr).unwrap();
        Ran {
            code: ran.status.code(),
            result: serde_json::from_slice(&ran.stdout).expect(&told),
            told,
        }
    }

    /// How many requests came so far: of the conversation, and to compact it.
    fn asked(&self) -> [usize; 2] {
        let seen = self.service.seen.lock().unwrap();
        [false, true].map(|summary| seen.iter().filter(|one| one.summary == summary).count())
    }
}

const FULL: u64 = 1_000_000;
const AGAIN: &str = "Trying that once more";

/// The words are of use without a terminal, and the reason is there.
fn is_turned_away(ran: &Ran) {
    let error = ran.result["error"].as_str().unwrap();
    assert_eq!(ran.code, Some(1), "{error}");
    assert_eq!(ran.result["outcome"], "unanswered");
    for part in ["--resume", "larger context window", "new conversation", WHY] {
        assert!(error.contains(part), "{part}: {error}");
        assert!(ran.told.contains(part), "{part}: {}", ran.told);
    }
    assert!(!error.contains("/compact"), "{error}");
}

fn each_run_tries_once(format: &'static str, base: &'static str, summary: Reply) {
    if own_home::ran_in_own_home() {
        return;
    }
    let then = vec![says("the first line"), says("the second line")];
    let script = Script::new(format, base, then, summary);
    let first = script.run("read the notes", None, FULL);
    is_turned_away(&first);
    assert!(!first.told.contains(AGAIN), "{}", first.told);
    let compactions = script.asked()[1];
    // A gateway may be asked in two forms, but no run asks more often than that
    assert!((1..=2).contains(&compactions));
    let name = first.result["conversation"].as_str().unwrap();
    for runs in 2..4 {
        let ran = script.run("what is the first line?", Some(name), FULL);
        is_turned_away(&ran);
        assert!(ran.told.contains(AGAIN), "{}", ran.told);
        assert_eq!(script.asked(), [4, runs * compactions]);
    }

    REFUSES.store(false, SeqCst);
    let [_, before] = script.asked();
    for (text, main) in [("the first line", 5), ("the second line", 6)] {
        let ran = script.run("what is the line?", Some(name), FULL);
        assert_eq!(ran.code, Some(0), "{}", ran.told);
        assert_eq!(ran.result["text"], text);
        assert_eq!(ran.told.contains(AGAIN), main == 5, "{}", ran.told);
        let [asked, compacted] = script.asked();
        assert_eq!(asked, main);
        assert!(compacted > before && compacted <= before + compactions);
    }
}

#[test]
fn a_run_goes_on_after_a_summary_that_failed() {
    each_run_tries_once("openai", KIMI, says(SUMMARY));
}

#[test]
fn a_run_goes_on_after_a_native_compaction_that_failed() {
    let sealed = Reply {
        sealed: true,
        ..says("")
    };
    each_run_tries_once("responses", "http://gateway.example/v1", sealed);
}

/// What the message advises helps although the compaction fails again.
#[test]
fn a_run_with_more_room_goes_on_without_a_summary() {
    if own_home::ran_in_own_home() {
        return;
    }
    let script = Script::new("openai", KIMI, vec![says("the first line")], says(SUMMARY));
    let first = script.run("read the notes", None, FULL);
    is_turned_away(&first);
    let name = first.result["conversation"].as_str().unwrap();
    let ran = script.run("what is the first line?", Some(name), 2 * FULL);
    assert_eq!(ran.code, Some(0), "{}", ran.told);
    assert_eq!(ran.result["text"], "the first line");
    assert_eq!(script.asked(), [5, 2]);
}
