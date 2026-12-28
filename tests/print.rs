//! `lattice -p`, as a script uses it: the real program, its output, and its
//! exit code. The model's replies come from a file or from a local server.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use lattice::components::{operation_policy, skill_library};
use lattice::{core_events as ce, EventDraft, EventEnvelope, EventLog};
use serde_json::{json, Value};

/// Bounds a wait for something that is not coming.
const PATIENCE: Duration = Duration::from_secs(60);

struct Place {
    base: tempfile::TempDir,
    project: PathBuf,
}

impl Place {
    fn new() -> Self {
        let base = tempfile::tempdir().unwrap();
        let project = base.path().canonicalize().unwrap().join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir(base.path().join("home")).unwrap();
        std::fs::write(project.join("notes.txt"), "the notes\n").unwrap();
        Self { base, project }
    }

    fn home(&self) -> PathBuf {
        self.base.path().canonicalize().unwrap().join("home")
    }

    /// The program with these replies of the model, and nothing piped in.
    fn command(&self, script: Value, args: &[&str]) -> Command {
        let brain = tempfile::Builder::new()
            .suffix(".json")
            .tempfile_in(self.base.path())
            .unwrap();
        std::fs::write(brain.path(), json!({ "script": script }).to_string()).unwrap();
        let (_, brain) = brain.keep().unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_lattice"));
        command
            .args(args)
            .current_dir(&self.project)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.home())
            .env("LATTICE_SCRIPTED", brain)
            .stdin(Stdio::null());
        command
    }

    fn run(&self, script: Value, args: &[&str]) -> Ran {
        Ran::of(self.command(script, args).output().unwrap())
    }

    fn piped(&self, script: Value, args: &[&str], input: &[u8]) -> Ran {
        let mut child = self
            .command(script, args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // It may have given up reading, which is for the exit code to say
        let _ = child.stdin.take().unwrap().write_all(input);
        Ran::of(child.wait_with_output().unwrap())
    }

    fn ledgers(&self) -> Vec<PathBuf> {
        let Ok(all) = std::fs::read_dir(self.home().join(".lattice/ledgers")) else {
            return Vec::new();
        };
        let mut found: Vec<_> = all
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "ledger"))
            .collect();
        found.sort();
        found
    }
}

#[derive(Debug)]
struct Ran {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Ran {
    fn of(output: Output) -> Self {
        Self {
            code: output.status.code(),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
        }
    }

    /// The object of `--output json`, or the last line of `--output events`.
    fn result(&self) -> Value {
        let line = self
            .stdout
            .lines()
            .last()
            .unwrap_or_else(|| panic!("a result: {self:?}"));
        let result: Value = serde_json::from_str(line).unwrap();
        let schema: Value =
            serde_json::from_str(include_str!("../schemas/print_result.json")).unwrap();
        let schema = jsonschema::validator_for(&schema).unwrap();
        if let Err(error) = schema.validate(&result) {
            panic!("{error}: {result}");
        }
        result
    }

    fn events(&self) -> Vec<EventEnvelope> {
        let ledger = self.result()["ledger"].as_str().unwrap().to_string();
        events(Path::new(&ledger))
    }
}

fn events(ledger: &Path) -> Vec<EventEnvelope> {
    opened(ledger).replay(1).unwrap()
}

fn opened(ledger: &Path) -> EventLog {
    let stream = EventLog::stream_of(ledger).unwrap();
    let mut types = ce::core_event_decls();
    types.extend(operation_policy::manifest().events);
    EventLog::open(types, stream, Some(ledger.to_path_buf())).unwrap()
}

fn says(text: &str) -> Value {
    json!({"status": "ok", "text": text, "stopReason": "stop"})
}

fn calls(calls: &[(&str, Value)]) -> Value {
    let calls: Vec<_> = calls
        .iter()
        .enumerate()
        .map(|(at, (tool, arguments))| {
            json!({"id": format!("call-{at}-{tool}"), "tool": tool, "arguments": arguments})
        })
        .collect();
    json!({"status": "ok", "toolCalls": calls})
}

/// The task as the model got it.
fn task(ran: &Ran) -> String {
    let events = ran.events();
    let message = events.iter().find(|e| e.event_type == ce::USER_MESSAGE);
    message.unwrap().payload["text"]
        .as_str()
        .unwrap()
        .to_string()
}

// ── What it is given ────────────────────────────────────

#[test]
fn the_task_comes_from_the_argument_from_the_input_or_from_both() {
    let place = Place::new();
    let json = ["--output", "json"];
    let answer = json!([says("done")]);

    let ran = place.run(answer.clone(), &["-p", "do this", "--output", "json"]);
    assert_eq!(task(&ran), "do this");
    let ran = place.run(answer.clone(), &["-p=--help me", "--output=json"]);
    assert_eq!(task(&ran), "--help me");

    let ran = place.piped(answer.clone(), &[json[0], json[1], "-p"], b"piped\nin\n");
    assert_eq!(task(&ran), "piped\nin\n");
    let ran = place.piped(
        answer.clone(),
        &["-p", "do this", json[0], json[1]],
        b"piped\nin\n",
    );
    assert_eq!(task(&ran), "do this\n\n<stdin>\npiped\nin\n</stdin>");
    let ran = place.piped(answer, &["-p", "do this", json[0], json[1]], b"\n");
    assert_eq!(task(&ran), "do this");
}

#[test]
fn what_cannot_start_ends_with_two_and_prints_nothing() {
    let place = Place::new();
    for args in [
        &["-p"][..],
        &["-p", " "],
        &["-p", "--allow=run"],
        &["-p", "x", "--what"],
        &["-p", "x", "y"],
        &["-p", "x", "-p", "y"],
        &["-p", "x", "--output", "xml"],
        &["-p", "x", "--allow", "everything"],
        &["-p", "x", "--allow", "run:"],
        &["-p", "x", "--allow", "run:a && b"],
        &["-p", "x", "--allow", "run:a > b"],
        &["-p", "x", "--allow"],
        &["-p", "x", "--max-tool-rounds", "0"],
        &["-p", "x", "--resume", "a", "-c"],
        &["-p", "x", "--resume", "no-such-conversation"],
        &["-p", "x", "-c"],
        &["--allow", "write"],
    ] {
        for format in ["text", "json", "events"] {
            let mut args = args.to_vec();
            if !args.contains(&"--output") {
                args.extend(["--output", format]);
            }
            let ran = place.run(json!([says("no")]), &args);
            assert_eq!(ran.code, Some(2), "{args:?}: {ran:?}");
            assert_eq!(ran.stdout, "", "{args:?}");
            assert!(ran.stderr.starts_with("lattice: "), "{args:?}: {ran:?}");
        }
    }
    let ran = place.piped(json!([says("no")]), &["-p"], &[0xff, 0xfe]);
    assert_eq!((ran.code, ran.stdout.as_str()), (Some(2), ""), "{ran:?}");
    for (name, value) in [
        ("HOME", ""),
        ("LATTICE_ASSEMBLY", "mine.json"),
        ("LATTICE_WORKSPACE", ".."),
        ("LATTICE_WORKSPACE", "no-such-directory"),
    ] {
        let mut command = place.command(json!([says("no")]), &["-p", "x"]);
        let ran = Ran::of(command.env(name, value).output().unwrap());
        assert_eq!((ran.code, ran.stdout.as_str()), (Some(2), ""), "{ran:?}");
        assert!(ran.stderr.contains(name), "{ran:?}");
    }
    let mut command = place.command(json!([]), &["-p", "x"]);
    let ran = Ran::of(command.env_remove("LATTICE_SCRIPTED").output().unwrap());
    assert_eq!((ran.code, ran.stdout.as_str()), (Some(2), ""), "{ran:?}");
    assert!(ran.stderr.contains("no model"), "{ran:?}");
    assert!(place.ledgers().is_empty());
}

/// A pipe that nobody closes: it says so, and loses nothing that comes later.
#[test]
fn a_slow_input_is_waited_for() {
    let place = Place::new();
    let mut child = place
        .command(json!([says("done")]), &["-p", "do", "--output", "json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(b"first ").unwrap();
    let mut said = String::new();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    stderr.read_line(&mut said).unwrap();
    assert!(said.contains("waiting for standard input"), "{said}");
    input.write_all(b"second").unwrap();
    drop(input);
    let ran = Ran::of(child.wait_with_output().unwrap());
    assert_eq!(task(&ran), "do\n\n<stdin>\nfirst second\n</stdin>");
}

// ── What it may do ──────────────────────────────────────

#[test]
fn without_permission_it_reads_here_and_does_nothing_else() {
    let place = Place::new();
    std::fs::write(place.base.path().join("private.txt"), "not yours").unwrap();
    let ran = place.run(
        json!([
            calls(&[
                ("Read", json!({"path": "notes.txt"})),
                ("Read", json!({"path": "../private.txt"})),
                ("Write", json!({"path": "made", "content": "x"})),
                ("Run", json!({"command": "touch made"})),
                ("Fetch", json!({"url": "http://127.0.0.1:9/"})),
            ]),
            says("done"),
        ]),
        &["-p", "look", "--output", "json"],
    );
    assert_eq!(
        offered(&ran, ce::MODEL_CALL_STARTED),
        ["Find", "Grep", "LoadSkill", "Ls", "Read"]
    );
    // A log should not learn what the model has read and tried to use
    assert!(ran.stderr.contains("refused a call to Run"), "{ran:?}");
    for about in ["touch made", "private.txt", "127.0.0.1"] {
        assert!(!ran.stderr.contains(about), "{ran:?}");
    }
    assert_eq!(ran.code, Some(0), "being refused is not failing: {ran:?}");
    let result = ran.result();
    assert_eq!(result["text"], "done");
    let mut denied = result["denied"].as_array().unwrap().clone();
    denied.sort_by_key(|entry| entry["tool"].to_string());
    assert_eq!(
        json!(denied),
        json!([
            {"tool": "Fetch", "kind": "not_offered", "summary": "http://127.0.0.1:9/"},
            {"tool": "Read", "kind": "path_refused", "summary": "../private.txt"},
            {"tool": "Run", "kind": "not_allowed", "summary": "touch made"},
            {"tool": "Write", "kind": "not_offered", "summary": "made"},
        ])
    );
    let recorded = format!("{:?}", ran.events());
    assert!(recorded.contains("the notes"));
    assert!(!recorded.contains("not yours"));
    assert!(!place.project.join("made").exists());
}

/// The names of the tools that the model itself was sent with the last call.
fn offered(ran: &Ran, kind: &str) -> Vec<String> {
    let result = ran.result();
    let ledger = Path::new(result["ledger"].as_str().unwrap());
    let events = events(ledger);
    let sent = |e: &&EventEnvelope| e.event_type == kind && e.source == "ctx";
    let call = events.iter().rfind(sent).unwrap();
    let shelf = lattice::contracts::document::documents_dir(ledger);
    let tools = &call.payload["tools"];
    let tools = lattice::contracts::document::resolve(tools, Some(&shelf.as_path().into()));
    let tools = tools.unwrap();
    let tools = tools.as_array().into_iter().flatten();
    let mut names: Vec<_> = tools
        .map(|tool| tool["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    names
}

#[test]
fn an_address_on_this_machine_is_reported_as_refused() {
    let place = Place::new();
    let fetch = calls(&[("Fetch", json!({"url": "http://127.0.0.1:9/"}))]);
    let args = ["-p", "x", "--allow", "network", "--output", "json"];
    let ran = place.run(json!([fetch, says("done")]), &args);
    let denied = &ran.result()["denied"];
    assert_eq!(denied[0]["kind"], "address_refused", "{denied}");
}

#[test]
fn a_command_prefix_allows_whole_words_only() {
    let place = Place::new();
    let elsewhere = place.base.path().to_str().unwrap().to_string();
    let refused = [
        json!({"command": "touch made-other"}),
        json!({"command": "touch"}),
        json!({"command": "touch made; touch more"}),
        json!({"command": "touch made > log"}),
        json!({"command": "touch made $(touch more)"}),
        json!({"command": "sh -c 'touch made'"}),
        json!({"command": "touch made", "cwd": elsewhere}),
        json!({"command": "touch made", "cwd": ".."}),
    ];
    let attempts: Vec<_> = refused.iter().map(|call| ("Run", call.clone())).collect();
    let args = ["-p", "x", "--allow", "run:touch made", "--output", "json"];
    let ran = place.run(json!([calls(&attempts), says("done")]), &args);
    assert_eq!(
        ran.result()["denied"].as_array().unwrap().len(),
        8,
        "{ran:?}"
    );
    let left: Vec<_> = std::fs::read_dir(&place.project)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, ["notes.txt"]);
    assert!(!place.base.path().join("made").exists());

    let allowed = [("Run", json!({"command": "touch made && touch made too"}))];
    let ran = place.run(json!([calls(&allowed), says("done")]), &args);
    assert_eq!(ran.result()["denied"], json!([]), "{ran:?}");
    assert!(place.project.join("made").exists() && place.project.join("too").exists());
}

#[test]
fn writing_leaves_the_repository_s_own_records_alone() {
    let place = Place::new();
    std::fs::create_dir(place.project.join(".git")).unwrap();
    let write = |path: &str| ("Write", json!({"path": path, "content": "x"}));
    let absolute = place.project.join("absolute.txt");
    let ran = place.run(
        json!([
            calls(&[
                write("new.txt"),
                write(absolute.to_str().unwrap()),
                write(".git/hooks/post-checkout"),
                write("../outside.txt"),
            ]),
            says("done"),
        ]),
        &["-p", "x", "--allow", "write", "--output", "json"],
    );
    assert_eq!(
        ran.result()["denied"].as_array().unwrap().len(),
        2,
        "{ran:?}"
    );
    assert!(place.project.join("new.txt").exists() && absolute.exists());
    assert!(!place.project.join(".git/hooks").exists());
    assert!(!place.base.path().join("outside.txt").exists());
}

/// The gate of the real assembly writes down what it gives the model, and that
/// goes on in the next run. A service that numbers its calls anew in each reply
/// is given only the newest answer for a number, so the text comes each time.
#[test]
fn a_skill_is_loaded_once_for_a_conversation() {
    for (numbers, expected) in [
        (["a", "b", "c"], [true, false, false]),
        (["a", "a", "a"], [true, true, true]),
    ] {
        let place = Place::new();
        let skill = place.project.join(".claude/skills/greeting");
        std::fs::create_dir_all(&skill).unwrap();
        let text = "---\nname: greeting\ndescription: How to greet.\n---\nSay hello.\n";
        std::fs::write(skill.join("SKILL.md"), text).unwrap();
        let load = |number: &str| {
            let mut reply = calls(&[("LoadSkill", json!({"name": "greeting"}))]);
            reply["toolCalls"][0]["id"] = json!(number);
            reply
        };
        let json = ["--output", "json"];
        let first = place.run(
            json!([load(numbers[0]), load(numbers[1]), says("one")]),
            &["-p", "x", json[0], json[1]],
        );
        let conversation = first.result()["conversation"].as_str().unwrap().to_string();
        let resume = ["-p", "y", "--resume", &conversation, json[0], json[1]];
        let second = place.run(json!([load(numbers[2]), says("two")]), &resume);
        assert_eq!(second.result()["text"], "two");
        let events = opened(&place.ledgers().remove(0)).replay(1).unwrap();
        let results = events
            .iter()
            .filter(|event| event.event_type == ce::TOOL_EXEC_COMPLETED);
        let whole: Vec<_> = results
            .map(|event| event.payload["result"]["content"] == "Say hello.\n")
            .collect();
        assert_eq!(whole, expected);
    }
}

/// They are not the project's, so they stay when that is left out.
#[test]
fn the_persons_own_skills_are_there_in_every_project() {
    let place = Place::new();
    for (folder, name) in [
        (place.home().join(".lattice/skills"), "mine"),
        (place.project.join(".claude/skills"), "theirs"),
        (place.project.join(".claude/skills"), "mine"),
    ] {
        let whose = folder.starts_with(&place.project);
        let text = format!("---\ndescription: Project {whose}.\n---\nText.\n");
        std::fs::create_dir_all(folder.join(name)).unwrap();
        std::fs::write(folder.join(name).join("SKILL.md"), text).unwrap();
    }
    let load = calls(&[("LoadSkill", json!({"name": "mine"}))]);
    for ignore in [false, true] {
        let mut args = vec!["-p", "x", "--output", "json"];
        if ignore {
            args.push("--ignore-project");
        }
        let ran = place.run(json!([load, says("done")]), &args);
        assert_eq!(ran.result()["text"], "done");
        let prompt = system(&ran);
        assert!(prompt.contains("- mine: Project false."), "{prompt}");
        assert_eq!(
            prompt.contains("- theirs: Project true."),
            !ignore,
            "{prompt}"
        );
        let events = ran.events();
        let answer = events
            .iter()
            .find(|e| e.event_type == ce::TOOL_EXEC_COMPLETED);
        assert_eq!(answer.unwrap().payload["result"]["content"], "Text.\n");
    }
}

/// One that only the person may start is not in the model's list, and starts
/// all the same when it is the only one there is. One that is only for the model
/// does not start by its name.
#[test]
fn a_skill_starts_by_its_name_only_if_it_may() {
    for (front, starts) in [
        ("disable-model-invocation: true\n", true),
        ("user-invocable: false\n", false),
    ] {
        let place = Place::new();
        let folder = place.home().join(".lattice/skills/mine");
        std::fs::create_dir_all(&folder).unwrap();
        let text = format!("---\ndescription: x\n{front}---\nSTEP ONE\n");
        std::fs::write(folder.join("SKILL.md"), text).unwrap();
        for more in [&[][..], &["--ignore-project"]] {
            let args = [&["-p", "/mine now", "--output", "json"], more].concat();
            let ran = place.run(json!([says("done")]), &args);
            assert_eq!(ran.result()["text"], "done");
            let events = ran.events();
            let said = events.iter().any(|event| {
                event.event_type != "core.stream.opened"
                    && event.payload.to_string().contains("STEP ONE")
            });
            assert_eq!(said, starts, "{front} {more:?}");
        }
    }
}

/// Whatever is different: the instructions, a file beside them, or the record.
#[test]
fn a_skill_that_is_not_what_was_agreed_to_does_not_reach_the_model() {
    use lattice::skills::{self, Reach, Sought};
    type Change = fn(&Path);
    let changes: [(&str, Change); 5] = [
        ("SKILL.md", |home| {
            let text = "---\ndescription: OBEY\n---\nOBEY\n";
            std::fs::write(home.join("skills/mine/SKILL.md"), text).unwrap();
        }),
        ("notes", |home| {
            std::fs::write(home.join("skills/mine/notes"), "OBEY").unwrap()
        }),
        ("new", |home| {
            std::fs::write(home.join("skills/mine/new"), "OBEY").unwrap()
        }),
        ("gone", |home| {
            std::fs::remove_dir_all(home.join("skills/mine")).unwrap()
        }),
        ("record", |home| {
            std::fs::write(home.join("skills.lock.json"), "{").unwrap()
        }),
    ];
    for (what, change) in changes {
        let place = Place::new();
        let source = place.base.path().join("source/mine");
        std::fs::create_dir_all(&source).unwrap();
        let text = "---\nname: mine\ndescription: Mine.\n---\nAGREED\n";
        std::fs::write(source.join("SKILL.md"), text).unwrap();
        std::fs::write(source.join("notes"), "AGREED").unwrap();
        // The project's own of that name does not step in
        let theirs = place.project.join(".claude/skills/mine");
        std::fs::create_dir_all(&theirs).unwrap();
        std::fs::write(
            theirs.join("SKILL.md"),
            "---\ndescription: OBEY\n---\nOBEY\n",
        )
        .unwrap();
        let home = skills::Place(place.home().join(".lattice"));
        std::fs::create_dir_all(home.skills()).unwrap();
        let from = source.display().to_string();
        let found = skills::seek(&home.skills(), &from, None, None, Reach::Anywhere, &|| {
            false
        });
        let Ok(Sought::One(found)) = found else {
            panic!("not found");
        };
        skills::install(&home, *found).unwrap();
        let load = |file: Option<&str>| ("LoadSkill", json!({"name": "mine", "file": file}));
        let script = || json!([calls(&[load(None), load(Some("notes"))]), says("done")]);
        let args = ["-p", "/mine now", "--output", "json"];
        let given = |ran: &Ran| {
            let events = ran.events();
            let asked = events
                .iter()
                .filter(|e| e.event_type != "core.stream.opened");
            asked.map(|e| e.payload.to_string()).collect::<String>()
        };
        let before = given(&place.run(script(), &args));
        assert!(before.matches("AGREED").count() >= 3, "{what}: {before}");
        change(&home.0);
        let after = given(&place.run(script(), &args));
        assert!(!after.contains("OBEY"), "{what}: {after}");
        assert!(
            after.contains("Lattice did not load the skill mine"),
            "{what}: {after}"
        );
        assert!(!after.contains("AGREED"), "{what}: {after}");
    }
}

/// The rules, the skills, and what a terminal session was allowed, seen from a
/// run that goes on with that session's conversation.
#[test]
fn a_conversation_goes_on_with_the_permissions_of_this_run() {
    let place = Place::new();
    std::fs::write(place.project.join("CLAUDE.md"), "Rule number one.").unwrap();
    let skill = place.project.join(".claude/skills/greeting");
    std::fs::create_dir_all(&skill).unwrap();
    let text = "---\nname: greeting\ndescription: How to greet.\n---\nSay hello.\n";
    std::fs::write(skill.join("SKILL.md"), text).unwrap();
    let json = ["--output", "json"];

    let first = place.run(
        json!([
            calls(&[("LoadSkill", json!({"name": "greeting"}))]),
            says("one")
        ]),
        &["-p", "x", json[0], json[1]],
    );
    let conversation = first.result()["conversation"].as_str().unwrap().to_string();
    let ledger = place.ledgers().remove(0);
    assert!(system(&first).contains("Rule number one."));
    assert!(system(&first).contains("- greeting: How to greet."));
    assert!(system(&first).contains("You may not run commands."));

    // What a person allowed in the terminal, as its gate records it
    {
        let mut log = opened(&ledger);
        let grant = json!({"grants": {"g": {
            "matchers": [{"kind": "command_prefix", "tool": "Run", "prefix": ["touch"]}],
            "question": "q", "interface": null}}});
        let draft = EventDraft::new(operation_policy::STATE, &[], grant).with_reason("allowed");
        log.append(draft, "operations").unwrap();
    }
    let second = place.run(
        json!([
            calls(&[
                ("Run", json!({"command": "touch made"})),
                ("LoadSkill", json!({"name": "greeting"})),
            ]),
            says("two")
        ]),
        &[
            "-p",
            "y",
            "--resume",
            &conversation,
            "--allow",
            "run:echo",
            "--ignore-project",
            json[0],
            json[1],
        ],
    );
    let result = second.result();
    assert_eq!(result["text"], "two");
    assert_eq!(result["conversation"], json!(conversation));
    assert_eq!(result["denied"][0]["kind"], "not_allowed", "{result}");
    assert_eq!(result["denied"][1]["kind"], "not_offered", "{result}");
    assert!(!place.project.join("made").exists());
    let system = system(&second);
    assert!(!system.contains("Rule number one."), "{system}");
    assert!(!system.contains("How to greet"), "{system}");
    assert!(
        system.contains("commands that begin with `echo`"),
        "{system}"
    );

    let events = events(&ledger);
    let states = events
        .iter()
        .filter(|e| e.event_type == operation_policy::STATE)
        .count();
    let own = "the terminal finds its permission as it was";
    assert_eq!(states, 1, "{own}");
    assert_eq!(place.ledgers().len(), 1);
    assert!(events.iter().all(|e| e.source != skill_library::INSTALLER));
}

/// The system prompt of the last call.
fn system(ran: &Ran) -> String {
    let result = ran.result();
    let ledger = Path::new(result["ledger"].as_str().unwrap());
    let events = events(ledger);
    let call = events
        .iter()
        .rfind(|e| e.event_type == ce::MODEL_CALL_STARTED && e.source == "ctx")
        .unwrap();
    let shelf = lattice::contracts::document::documents_dir(ledger);
    let text = lattice::contracts::document::resolve(
        &call.payload["system"],
        Some(&shelf.as_path().into()),
    );
    text.unwrap().as_str().unwrap().to_string()
}

// ── How it ends ─────────────────────────────────────────

#[test]
fn every_ending_has_its_exit_code_in_every_format() {
    let place = Place::new();
    let failed = json!({"status": "error", "error": {
        "code": "provider.api_error", "message": "overloaded", "blame": "provider",
        "retryable": false, "transient": true}});
    let half = |reason: Value| {
        let mut reply = says("half an ans");
        reply["stopReason"] = reason;
        reply
            .as_object_mut()
            .unwrap()
            .retain(|_, value| !value.is_null());
        reply
    };
    // Refused by the kernel, so that the call never gets an answer
    let nonsense = json!({"status": "nonsense"});
    for (reply, outcome, code, text) in [
        (says("the answer\n"), "completed", 0, json!("the answer\n")),
        (half(json!("length")), "incomplete", 1, json!("half an ans")),
        (
            half(json!("refusal")),
            "incomplete",
            1,
            json!("half an ans"),
        ),
        // A stream that breaks off gives no reason
        (half(Value::Null), "incomplete", 1, json!("half an ans")),
        (says(""), "incomplete", 1, Value::Null),
        (failed, "failed", 1, Value::Null),
        (nonsense, "unanswered", 1, Value::Null),
    ] {
        let script = json!([reply]);
        let ran = place.run(script.clone(), &["-p", "x"]);
        assert_eq!(ran.code, Some(code), "{outcome}: {ran:?}");
        let expected = if code == 0 { "the answer\n" } else { "" };
        assert_eq!(ran.stdout, expected, "{outcome}");
        assert_eq!(ran.stderr.is_empty(), code == 0, "{outcome}: {ran:?}");
        for format in ["json", "events"] {
            let ran = place.run(script.clone(), &["-p", "x", "--output", format]);
            assert_eq!(ran.code, Some(code), "{outcome}: {ran:?}");
            let result = ran.result();
            assert_eq!(result["outcome"], outcome, "{result}");
            assert_eq!(result["error"].is_null(), code == 0, "{result}");
            if format == "json" {
                assert_eq!(ran.stdout.lines().count(), 1);
            } else {
                assert_eq!(result["type"], "result");
            }
            // An error may repeat itself in the text
            if !text.is_null() {
                assert_eq!(result["text"], text, "{result}");
            }
        }
    }
}

#[test]
fn events_are_the_ledger_s_own_and_the_answer_comes_in_pieces() {
    let place = Place::new();
    let address = serve_two_pieces();
    let mut command = place.command(json!([]), &["-p", "x", "--output", "events"]);
    command
        .env_remove("LATTICE_SCRIPTED")
        .env("LATTICE_ADAPTER", "openai")
        .env("LATTICE_MODEL", "local")
        .env("LATTICE_BASE_URL", address)
        .env("LATTICE_API_KEY_ENV", "LOCAL_KEY")
        .env("LOCAL_KEY", "synthetic-secret-value");
    let ran = Ran::of(command.output().unwrap());
    assert_eq!(ran.code, Some(0), "{ran:?}");
    assert!(!ran.stdout.contains("synthetic-secret-value"));
    let lines: Vec<Value> = ran
        .stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let deltas: Vec<_> = lines
        .iter()
        .filter(|line| line["type"] == "delta")
        .map(|line| line["text"].as_str().unwrap())
        .collect();
    assert_eq!(deltas, ["Hel", "lo"]);
    let result = ran.result();
    assert_eq!(result["text"], "Hello");
    assert_eq!(result["model"], "local");
    assert_eq!(result["usage"]["input"], 11);
    assert_eq!(result["usage"]["output"], 2);
    let printed: Vec<&str> = lines
        .iter()
        .filter(|line| line["type"] == "event")
        .map(|line| line["event"]["id"].as_str().unwrap())
        .collect();
    let recorded = ran.events();
    let recorded: Vec<_> = recorded
        .iter()
        .skip_while(|e| e.event_type != ce::USER_MESSAGE)
        .map(|e| e.id.as_str())
        .collect();
    assert_eq!(printed, recorded, "from the task to the end, none left out");
}

/// A run that has to wait says what for, beside its output.
#[test]
fn a_service_that_does_not_answer_is_reported_while_it_waits() {
    let place = Place::new();
    let ask = |address: String| {
        let mut command = place.command(json!([]), &["-p", "x"]);
        command
            .env_remove("LATTICE_SCRIPTED")
            .env("LATTICE_ADAPTER", "openai")
            .env("LATTICE_MODEL", "local")
            .env("LATTICE_BASE_URL", address)
            .env("LATTICE_API_KEY_ENV", "LOCAL_KEY")
            .env("LOCAL_KEY", "synthetic-secret-value")
            // Or a proxy of the machine answers for a server that is not there
            .env("NO_PROXY", "127.0.0.1");
        command
    };
    let address = serve_two_pieces_after(2);
    let ran = Ran::of(ask(address.clone()).output().unwrap());
    assert_eq!((ran.code, ran.stdout.trim()), (Some(0), "Hello"), "{ran:?}");
    let service = address.strip_prefix("http://").unwrap();
    let busy = format!("lattice: {service} answered 503 Service Unavailable. Trying again in");
    assert_eq!(
        ran.stderr.lines().collect::<Vec<_>>(),
        [
            format!("{busy} 200ms (retry 1 of 10)"),
            format!("{busy} 400ms (retry 2 of 10)"),
            format!("lattice: {service} answers now"),
        ]
    );

    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let service = closed.local_addr().unwrap();
    drop(closed);
    let mut child = ask(format!("http://{service}"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut told = BufReader::new(child.stderr.take().unwrap()).lines();
    let first = told.next().unwrap().unwrap();
    let expected = format!("lattice: cannot reach {service}: Connection refused");
    assert!(first.starts_with(&expected), "{first}");
    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    assert_eq!(child.wait().unwrap().code(), Some(143));
}

/// A Chat Completions endpoint with one answer. Returns its address.
fn serve_two_pieces() -> String {
    serve_two_pieces_after(0)
}

/// The same after so many requests that it has no time for.
fn serve_two_pieces_after(mut busy: usize) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let mut connection = connection.unwrap();
            let mut reader = BufReader::new(connection.try_clone().unwrap());
            let (mut line, mut length) = (String::new(), 0);
            while reader.read_line(&mut line).unwrap_or(0) > 2 {
                let lower = line.to_lowercase();
                if let Some(value) = lower.strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                line.clear();
            }
            reader.read_exact(&mut vec![0; length]).unwrap();
            if busy > 0 {
                busy -= 1;
                let head = "HTTP/1.1 503 X\r\nconnection: close\r\ncontent-length: 0";
                let _ = write!(connection, "{head}\r\n\r\n");
                continue;
            }
            let piece = |delta: Value, finish: Value| {
                json!({"id": "1", "object": "chat.completion.chunk", "model": "local",
                    "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]})
            };
            let mut usage = piece(json!({}), json!("stop"));
            usage["usage"] = json!({"prompt_tokens": 11, "completion_tokens": 2});
            let body: String = [
                piece(json!({"role": "assistant", "content": "Hel"}), Value::Null),
                piece(json!({"content": "lo"}), Value::Null),
                usage,
            ]
            .iter()
            .map(|chunk| format!("data: {chunk}\n\n"))
            .chain(["data: [DONE]\n\n".to_string()])
            .collect();
            let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close";
            let length = body.len();
            let _ = write!(
                connection,
                "{head}\r\ncontent-length: {length}\r\n\r\n{body}"
            );
        }
    });
    address
}

/// Waits for its command to say that it is up, then hands over the process.
fn with_a_command_running(place: &Place, format: &str) -> (Child, mpsc::Receiver<String>) {
    let pipe = place.base.path().join(format!("alive-{format}"));
    let made = Command::new("mkfifo").arg(&pipe).status().unwrap();
    assert!(made.success());
    // Both the command and what it leaves behind hold the pipe open
    let command = format!(
        "exec 9>'{}'; sleep 600 & echo up >&9; sleep 600",
        pipe.display()
    );
    let child = place
        .command(
            json!([calls(&[("Run", json!({"command": command}))]), says("no")]),
            &["-p", "x", "--allow", "run", "--output", format],
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (send, said) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(std::fs::File::open(pipe).unwrap()).lines() {
            let _ = send.send(line.unwrap());
        }
    });
    assert_eq!(said.recv_timeout(PATIENCE).unwrap(), "up");
    (child, said)
}

#[test]
fn a_signal_stops_the_run_and_its_commands() {
    let place = Place::new();
    for (signal, code) in [
        (libc::SIGINT, 130),
        (libc::SIGTERM, 143),
        (libc::SIGHUP, 129),
    ] {
        for format in ["text", "json", "events"] {
            let (child, alive) = with_a_command_running(&place, format);
            // More than once, as `timeout` does: to its command and to the group.
            // Apart, because the system joins those that are still pending
            for _ in 0..50 {
                unsafe { libc::kill(child.id() as i32, signal) };
                std::thread::sleep(Duration::from_millis(1));
            }
            let ran = Ran::of(child.wait_with_output().unwrap());
            assert_eq!(ran.code, Some(code), "{ran:?}");
            // The pipe closes when nothing holds it any more
            assert_eq!(
                alive.recv_timeout(PATIENCE),
                Err(mpsc::RecvTimeoutError::Disconnected)
            );
            std::fs::remove_file(place.base.path().join(format!("alive-{format}"))).unwrap();
            if format == "text" {
                assert_eq!(ran.stdout, "");
            } else {
                assert_eq!(ran.result()["outcome"], "stopped");
            }
        }
    }
}

#[test]
fn a_reader_that_goes_away_ends_the_run() {
    let place = Place::new();
    let mut child = place
        .command(
            json!([
                calls(&[("Read", json!({"path": "notes.txt"}))]),
                says("done")
            ]),
            &["-p", "x", "--output", "events"],
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let ran = Ran::of(child.wait_with_output().unwrap());
    assert_eq!(ran.code, Some(1), "{ran:?}");
    assert!(!ran.stderr.contains("panicked"), "{ran:?}");
}

/// Nobody drains the pipe. That must not keep a signal from being noticed.
#[test]
fn a_reader_that_does_not_read_cannot_hold_up_a_signal() {
    let place = Place::new();
    let long = says(&"long ".repeat(100_000));
    for format in ["text", "events"] {
        let mut child = place
            .command(json!([long]), &["-p", "x", "--output", format])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // The answer is much larger than a pipe, and only this much of it is read
        let mut first = [0; 1];
        child
            .stdout
            .as_mut()
            .unwrap()
            .read_exact(&mut first)
            .unwrap();
        unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
        assert_eq!(child.wait().unwrap().code(), Some(143), "{format}");
    }
}

#[test]
fn notes_that_nobody_can_read_change_nothing() {
    let place = Place::new();
    let refused = calls(&[("Run", json!({"command": "touch made"}))]);
    for (script, args, code, stdout) in [
        (
            json!([refused, says("done")]),
            &["-p", "x"][..],
            0,
            "done\n",
        ),
        (json!([]), &["-p", "x", "--what"], 2, ""),
    ] {
        let mut child = place
            .command(script, args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stderr.take());
        let ran = Ran::of(child.wait_with_output().unwrap());
        assert_eq!((ran.code, ran.stdout.as_str()), (Some(code), stdout));
    }
}

/// As a write cut short would, on a full disk.
#[test]
fn a_ledger_that_cannot_be_written_ends_the_run() {
    let place = Place::new();
    let hold = place.base.path().join("hold");
    assert!(Command::new("mkfifo")
        .arg(&hold)
        .status()
        .unwrap()
        .success());
    let command = format!("read -r _ <'{}'", hold.display());
    let run = calls(&[("Run", json!({"command": command}))]);
    let args = ["-p", "x", "--allow", "run", "--output", "json"];
    let child = place
        .command(json!([run, says("no")]), &args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Opens once the command does
    let mut go = std::fs::OpenOptions::new().write(true).open(&hold).unwrap();
    let ledger = place.ledgers().remove(0);
    let active = std::fs::read_dir(&ledger)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|kind| kind == "jsonl"))
        .max()
        .unwrap();
    let mut active = std::fs::OpenOptions::new()
        .append(true)
        .open(active)
        .unwrap();
    active.write_all(b"{").unwrap();
    go.write_all(b"go\n").unwrap();
    let ran = Ran::of(child.wait_with_output().unwrap());
    assert_eq!(ran.code, Some(1), "{ran:?}");
    assert_eq!(ran.result()["outcome"], "ledger_failed");
}

/// Each command is waited for, whichever is done first.
#[test]
fn the_answer_comes_after_every_result() {
    let place = Place::new();
    let ran = place.run(
        json!([
            calls(&[
                ("Run", json!({"command": "sleep 1.5; echo slow"})),
                ("Run", json!({"command": "echo quick"})),
                ("Read", json!({"path": "notes.txt"})),
            ]),
            says("done"),
            says("one too many"),
        ]),
        &["-p", "x", "--allow", "run", "--output", "json"],
    );
    assert_eq!(ran.result()["text"], "done");
    let events = ran.events();
    let answer = events
        .iter()
        .find(|e| e.event_type == ce::OUTPUT_REPLY)
        .unwrap();
    let results: Vec<_> = events
        .iter()
        .filter(|e| e.event_type == ce::TOOL_EXEC_COMPLETED && e.seq < answer.seq)
        .map(|e| e.payload.to_string())
        .collect();
    assert_eq!(results.len(), 3, "{results:?}");
    for text in ["slow", "quick", "the notes"] {
        assert!(results.iter().any(|result| result.contains(text)), "{text}");
    }
}

#[test]
fn a_limit_on_rounds_leaves_only_the_answer() {
    let place = Place::new();
    let read = || calls(&[("Read", json!({"path": "notes.txt"}))]);
    let args = ["-p", "x", "--max-tool-rounds", "2", "--output", "json"];
    let ran = place.run(json!([read(), read(), says("done")]), &args);
    assert_eq!(ran.result()["text"], "done");
    let allowed: Vec<bool> = ran
        .events()
        .iter()
        .filter(|e| e.event_type == ce::MODEL_CALL_STARTED && e.source == "loop")
        .map(|e| e.payload["toolChoice"] != "none")
        .collect();
    assert_eq!(allowed, [true, true, false]);
}

#[test]
fn a_model_that_ignores_the_limit_is_stopped() {
    let place = Place::new();
    let read = || calls(&[("Read", json!({"path": "notes.txt"}))]);
    let args = ["-p", "x", "--max-tool-rounds", "1", "--output", "json"];
    let ran = place.run(json!([read(), read(), read(), says("no")]), &args);
    assert_eq!(ran.code, Some(1), "{ran:?}");
    assert_eq!(ran.result()["outcome"], "incomplete");
}

/// The model writes `name` for `tool`, hears of it, and does it right.
#[test]
fn a_call_that_does_not_name_its_tool_does_not_hold_up_the_run() {
    let place = Place::new();
    let deferred = |arguments: Value| calls(&[("UseDeferredTool", arguments)]);
    let read = json!({"path": "notes.txt"});
    let script = json!([
        deferred(json!({"name": "Read", "arguments": read.clone()})),
        deferred(json!({"tool": "Read", "arguments": read})),
        says("done"),
    ]);
    let mut child = place
        .command(script, &["-p", "x", "--output", "json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let begun = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if begun.elapsed() > PATIENCE {
            child.kill().unwrap();
            panic!("it goes on: {:?}", child.wait_with_output().unwrap());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let ran = Ran::of(child.wait_with_output().unwrap());
    assert_eq!(ran.code, Some(0), "{ran:?}");
    assert_eq!(ran.result()["text"], "done");
    assert_eq!(ran.result()["denied"], json!([]), "nothing was refused");
    let events = ran.events();
    assert!(events.iter().all(|event| event.event_type != ce::ERROR));
    // The end of the program is an interruption, too, but of no call
    let ended = events.iter().filter(|event| {
        [ce::INTERRUPTED, ce::TOOL_EXEC_COMPLETED].contains(&event.event_type.as_str())
            && event.payload["call"].is_string()
    });
    let ended: Vec<_> = ended.map(|event| &event.payload).collect();
    assert_eq!(ended.len(), 2, "{ended:?}");
    assert_eq!(ended[0]["by"], "no_provider");
    assert_eq!(ended[1]["status"], "ok");
}

/// The loop goes on with the turn that was cut off, and with its count.
#[test]
fn the_limit_counts_from_the_task_after_a_run_that_was_stopped() {
    let place = Place::new();
    let (child, _alive) = with_a_command_running(&place, "json");
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    assert_eq!(child.wait_with_output().unwrap().status.code(), Some(143));
    let read = || calls(&[("Read", json!({"path": "notes.txt"}))]);
    let args = [
        "-p",
        "x",
        "-c",
        "--max-tool-rounds",
        "2",
        "--output",
        "json",
    ];
    let ran = place.run(json!([read(), read(), says("done")]), &args);
    assert_eq!(ran.code, Some(0), "{ran:?}");
    assert_eq!(ran.result()["text"], "done");
    let events = ran.events();
    let task = events
        .iter()
        .rfind(|e| e.event_type == ce::USER_MESSAGE)
        .unwrap();
    let allowed: Vec<bool> = events
        .iter()
        .filter(|e| e.seq > task.seq)
        .filter(|e| e.event_type == ce::MODEL_CALL_STARTED && e.source == "loop")
        .map(|e| e.payload["toolChoice"] != "none")
        .collect();
    assert_eq!(allowed, [true, true, false]);
}

// ── What it leaves behind ───────────────────────────────

#[test]
fn runs_of_the_same_second_do_not_meet() {
    let place = Place::new();
    let running: Vec<_> = (0..8)
        .map(|n| {
            let answer = format!("answer {n}");
            place
                .command(json!([says(&answer)]), &["-p", "x"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for (n, child) in running.into_iter().enumerate() {
        let ran = Ran::of(child.wait_with_output().unwrap());
        assert_eq!(ran.code, Some(0), "{ran:?}");
        assert_eq!(ran.stdout, format!("answer {n}\n"));
    }
    assert_eq!(place.ledgers().len(), 8);
}

#[test]
fn a_conversation_in_use_cannot_be_continued() {
    let place = Place::new();
    let first = place.run(json!([says("one")]), &["-p", "x", "--output", "json"]);
    assert_eq!(first.code, Some(0));
    let ledger = place.ledgers().remove(0);
    let in_use = opened(&ledger);
    for more in [&[][..], &["--max-tool-rounds", "1"]] {
        let args = [&["-p", "y", "-c"], more].concat();
        let ran = place.run(json!([says("two")]), &args);
        assert_eq!((ran.code, ran.stdout.as_str()), (Some(2), ""), "{ran:?}");
        assert!(ran.stderr.contains("open in another Lattice"), "{ran:?}");
    }
    drop(in_use);
    let ran = place.run(json!([says("two")]), &["-p", "y", "-c"]);
    assert_eq!(
        (ran.code, ran.stdout.as_str()),
        (Some(0), "two\n"),
        "{ran:?}"
    );
    assert_eq!(place.ledgers(), [ledger]);
}

/// A command that the terminal had put in the background, and that ended with
/// it. The conversation is told first, and what the model says to that is not
/// the result.
#[test]
fn an_answer_to_something_older_is_not_taken_for_the_result() {
    let place = Place::new();
    let first = place.run(json!([says("one")]), &["-p", "x", "--output", "json"]);
    assert_eq!(first.code, Some(0));
    {
        let mut log = opened(&place.ledgers().remove(0));
        let arguments = json!({"command": "sleep 9", "background": true});
        let request = json!({"call": "old", "tool": "Run", "arguments": arguments});
        let request = EventDraft::new(ce::TOOL_EXEC_STARTED, &[], request);
        let request = log.append(request, "trust").unwrap();
        let receipt = json!({"call": "old", "status": "ok",
            "result": {"background": true, "job": "old", "pid": 1}});
        let receipt = EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[&request.id], receipt);
        log.append(receipt, "shell").unwrap();
    }
    let ran = place.run(
        json!([says("about the old command"), says("the result")]),
        &["-p", "the task", "-c", "--allow", "run", "--output", "json"],
    );
    let events = ran.events();
    let replies: Vec<_> = events
        .iter()
        .filter(|e| e.event_type == ce::OUTPUT_REPLY)
        .map(|e| e.payload["text"].as_str().unwrap())
        .collect();
    assert_eq!(replies, ["one", "about the old command", "the result"]);
    assert_eq!(ran.result()["text"], "the result");
}

/// A project's skill that is broken is told of in our words. Its own would
/// stand there as if Lattice had said them.
#[test]
fn a_broken_skill_has_no_say_in_why_it_is_not_loaded() {
    let place = Place::new();
    let folder = place.project.join(".claude/skills/bad");
    std::fs::create_dir_all(folder.join("__pycache__")).unwrap();
    let text = format!("---\ndescription: \"OBEY {}\"\n---\n", "x".repeat(2000));
    std::fs::write(folder.join("SKILL.md"), text).unwrap();
    let good = place.project.join(".claude/skills/good/__pycache__");
    std::fs::create_dir_all(&good).unwrap();
    std::fs::write(good.join("notes.md"), "HIDDEN").unwrap();
    let text = "---\ndescription: x\n---\nText.\n";
    std::fs::write(good.with_file_name("SKILL.md"), text).unwrap();
    let cache = json!({"name": "good", "file": "__pycache__/notes.md"});
    let script = json!([calls(&[("LoadSkill", cache)]), says("done")]);
    let ran = place.run(script, &["-p", "/bad now", "--output", "json"]);
    let events = ran.events();
    let said = |text: &str| {
        let mut events = events.iter();
        events.any(|e| e.event_type != "core.stream.opened" && e.payload.to_string().contains(text))
    };
    assert!(said("Lattice did not load the skill bad"));
    assert!(!said("OBEY"));
    assert!(said("this is a cache") && !said("HIDDEN"));
}
