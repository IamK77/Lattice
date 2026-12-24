//! Histories as the ledger would have them, with real files.

use serde_json::json;
use sha2::{Digest, Sha256};

use super::*;
use crate::kernel::log::EventLog;
use crate::{EventDraft, EventTypeDecl};

/// The name of a file, and the beginning of the sum of what it gets.
type Went = (String, Option<String>);

struct Here {
    base: tempfile::TempDir,
    log: EventLog,
    calls: usize,
}

fn content(text: &str) -> Value {
    json!({"sha256": format!("{:x}", Sha256::digest(text)), "bytes": text.len()})
}

fn kept(text: &str) -> Value {
    let mut content = content(text);
    content["mode"] = json!(0o644);
    content
}

impl Here {
    fn new() -> Self {
        let mut types = ce::core_event_decls();
        for kind in [
            FILE_CHANGE,
            FILE_RETURN,
            UNDONE,
            COMMAND_STARTED,
            STREAM_REQUESTED,
        ] {
            types.push(EventTypeDecl::new(kind, "of a component"));
        }
        Self {
            base: tempfile::tempdir().unwrap(),
            log: EventLog::in_memory(types, "s"),
            calls: 0,
        }
    }

    fn at(&self, name: &str) -> PathBuf {
        self.base.path().canonicalize().unwrap().join(name)
    }

    fn event(&mut self, kind: &str, causes: &[&str], payload: Value) -> EventEnvelope {
        let draft = EventDraft::new(kind, causes, payload);
        self.log.append(draft, "x").unwrap()
    }

    /// A call that a gate let through, and what it started.
    fn runs(&mut self, tool: &str, arguments: Value, kind: &str) {
        let call = self.call(tool, arguments);
        self.event(kind, &[&call], json!({}));
    }

    fn call(&mut self, tool: &str, arguments: Value) -> String {
        self.calls += 1;
        let call = json!({"call": self.calls.to_string(), "tool": tool, "arguments": arguments});
        self.event(ce::TOOL_EXEC_STARTED, &[], call).id
    }

    fn ends(&mut self, request: &str, status: &str) {
        let answer = json!({"call": self.calls.to_string(), "status": status, "result": "r",
            "error": {"code": "c", "message": "m", "blame": "request"}});
        self.event(ce::TOOL_EXEC_COMPLETED, &[request], answer);
    }

    fn told(&mut self, request: &str, name: &str, before: Value, after: Value) {
        let path = self.at(name);
        let mut change = json!({"call": "c", "path": path, "after": after});
        match before.as_str() {
            Some(why) => change["notKept"] = json!(why),
            None => change["before"] = before,
        }
        self.event(FILE_CHANGE, &[request], change);
    }

    /// A change that was made.
    fn change(&mut self, name: &str, before: Value, after: &str) {
        let request = self.call("Write", json!({}));
        self.told(&request, name, before, content(after));
        self.ends(&request, "ok");
    }

    fn now(&self, name: &str, text: &str) {
        std::fs::write(self.at(name), text).unwrap();
    }

    fn plan(&self, since: u64) -> Plan {
        plan(&self.log.reader(), since).unwrap()
    }

    fn commands(&self, since: u64) -> Vec<String> {
        let commands = self.plan(since).commands;
        commands.into_iter().map(|ran| ran.command).collect()
    }

    /// Which files go back to what, and which stay for which reason.
    fn told_of(&self, since: u64) -> (Vec<Went>, Vec<(String, Why)>) {
        let plan = self.plan(since);
        let name = |path: &Path| path.file_name().unwrap().to_str().unwrap().to_string();
        let back = plan.back.iter().map(|back| {
            let to = back.to.as_ref().map(|to| to.sha256[..8].to_string());
            (name(&back.path), to)
        });
        let left = plan
            .left
            .iter()
            .map(|left| (name(&left.path), left.why.clone()));
        (back.collect(), left.collect())
    }
}

fn short(text: &str) -> Option<String> {
    Some(content(text)["sha256"].as_str().unwrap()[..8].to_string())
}

#[test]
fn files_go_back_to_what_they_were_before_the_first_change() {
    let mut here = Here::new();
    here.change("twice", kept("a"), "b");
    here.change("new", Value::Null, "n");
    here.change("twice", kept("b"), "c");
    here.change("undone", kept("x"), "y");
    here.change("undone", kept("y"), "x");
    for (name, text) in [("twice", "c"), ("new", "n"), ("undone", "x")] {
        here.now(name, text);
    }
    let (back, left) = here.told_of(1);
    assert_eq!(back, [("new".into(), None), ("twice".into(), short("a"))]);
    assert_eq!(left, []);
    let plan = here.plan(1);
    let twice = &plan.back[1];
    assert_eq!(twice.from.as_ref().unwrap().bytes, 1);
    assert_eq!(twice.to.as_ref().unwrap().mode, Some(0o644));
    // Only what happened since then: "twice" to what it was in between
    let third = 7;
    let (back, _) = here.told_of(third);
    assert_eq!(back, [("twice".into(), short("b"))]);
    assert_eq!(here.told_of(100), (vec![], vec![]));
}

#[test]
fn what_somebody_else_changed_stays() {
    let mut here = Here::new();
    here.change("after", kept("a"), "b");
    here.now("after", "theirs");
    here.change("between", kept("a"), "b");
    here.change("between", kept("theirs"), "c");
    here.now("between", "c");
    here.change("deleted", kept("a"), "b");
    here.change("created", Value::Null, "n");
    here.now("created", "theirs");
    // It is what it was already, whoever did that
    here.change("back", kept("a"), "b");
    here.now("back", "a");
    // Nor does it matter then what is known of it
    here.change("unknown", kept("a"), "b");
    here.change("unknown", json!("too large"), "c");
    here.now("unknown", "a");
    let (back, left) = here.told_of(1);
    assert_eq!(back, []);
    let expected = ["after", "between", "created", "deleted"];
    let expected: Vec<_> = expected.map(|name| (name.to_string(), Why::Changed)).into();
    assert_eq!(left, expected);
}

#[test]
fn what_was_not_kept_or_cannot_be_read_stays() {
    let mut here = Here::new();
    here.change("large", json!("it is larger than 8 MiB"), "b");
    here.now("large", "b");
    here.change("then", kept("a"), "b");
    here.change("then", json!("it cannot be read"), "c");
    here.now("then", "c");
    here.change("folder", kept("a"), "b");
    std::fs::create_dir(here.at("folder")).unwrap();
    let (back, left) = here.told_of(1);
    assert_eq!(back, []);
    let why = |name: &str| {
        let left = left.iter().find(|(other, _)| other == name).unwrap();
        match &left.1 {
            Why::NotKept(why) | Why::Failed(why) => why.clone(),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(why("large"), "it is larger than 8 MiB");
    assert_eq!(why("then"), "it cannot be read");
    assert!(why("folder").contains("directory"));
}

/// It may have changed the file or not. An empty file has nothing to lose. For
/// a beginning of what it was to get, see `tests/file_undo.rs`: that is only
/// known with what was kept.
#[test]
fn a_call_that_was_cut_short_is_judged_by_the_file() {
    let mut here = Here::new();
    let after = "what it was to get";
    for (name, now) in [
        ("made", after),
        ("not-made", "a"),
        ("emptied", ""),
        ("other", "What it"),
        ("longer", "what it was to get and more"),
    ] {
        let request = here.call("Write", json!({"content": after}));
        here.told(&request, name, kept("a"), content(after));
        here.now(name, now);
    }
    let (back, left) = here.told_of(1);
    let expected = ["emptied", "made"].map(|name| (name.to_string(), short("a")));
    assert_eq!(back, expected);
    let unclear = ["longer", "other"].map(|name| (name.to_string(), Why::Unclear(None)));
    assert_eq!(left, unclear);

    // A later change says what the one before had left
    for (name, found) in [("made", after), ("emptied", ""), ("other", "x")] {
        here.change(name, kept(found), "c");
        here.now(name, "c");
    }
    let (back, left) = here.told_of(1);
    assert_eq!(back, expected);
    assert_eq!(left, unclear);
}

/// Then the file was as before, and an empty one is somebody's own.
#[test]
fn a_call_that_was_answered_has_not_begun_anything() {
    let mut here = Here::new();
    for (name, status) in [("refused", "error"), ("whole", "ok")] {
        let request = here.call("Write", json!({"content": "after"}));
        here.told(&request, name, kept("a"), content("after"));
        here.ends(&request, status);
        here.now(name, "");
    }
    // Somebody else says so for one that nobody answered
    let request = here.call("Write", json!({"content": "after"}));
    here.told(&request, "killed", kept("a"), content("after"));
    let answer = json!({"call": "1", "status": "error",
        "error": {"code": "c", "message": "m", "blame": "request"}});
    let draft = EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[&request], answer);
    here.log.append(draft, "kernel").unwrap();
    here.now("killed", "");
    // One that says that it could not put it right
    let request = here.call("Write", json!({"content": "after"}));
    here.told(&request, "damaged", kept("a"), content("after"));
    let answer = json!({"call": "1", "status": "error",
        "error": {"code": "c", "message": "m", "blame": "request", "damaged": true}});
    here.event(ce::TOOL_EXEC_COMPLETED, &[&request], answer);
    here.now("damaged", "");
    let (back, left) = here.told_of(1);
    assert_eq!(
        back,
        ["damaged", "killed"].map(|name| (name.to_string(), short("a")))
    );
    assert_eq!(
        left,
        ["refused", "whole"].map(|name| (name.to_string(), Why::Changed))
    );
}

/// Renamed in letter case between two changes, and then removed.
#[test]
fn a_file_that_is_gone_is_known_by_its_name_in_any_case() {
    let mut here = Here::new();
    here.change("File", Value::Null, "b");
    here.change("file", kept("b"), "c");
    assert_eq!(here.told_of(1), (vec![], vec![]), "as before the first");
    // There and back again
    here.change("Notes", Value::Null, "1");
    here.change("notes", kept("1"), "2");
    here.change("Notes", kept("2"), "3");
    assert_eq!(here.told_of(1), (vec![], vec![]));
    // These were two files
    here.change("One", Value::Null, "b");
    here.change("one", kept("x"), "c");
    let (back, left) = here.told_of(1);
    assert_eq!(back, []);
    assert_eq!(left, [("one".into(), Why::Changed)]);
}

#[test]
fn a_file_under_two_names_is_one_file() {
    let mut here = Here::new();
    here.now("one", "");
    std::fs::hard_link(here.at("one"), here.at("two")).unwrap();
    here.change("one", kept("a"), "b");
    here.change("two", kept("b"), "c");
    here.now("two", "c");
    let (back, left) = here.told_of(1);
    assert_eq!((back, left), (vec![("two".into(), short("a"))], vec![]));
    // Made anew, removing one name would leave the other
    here.now("made", "");
    std::fs::hard_link(here.at("made"), here.at("other")).unwrap();
    here.change("made", Value::Null, "b");
    here.change("other", kept("b"), "c");
    here.now("other", "c");
    let (back, left) = here.told_of(1);
    assert_eq!(back.len(), 2);
    assert_eq!(back[0], ("other".into(), short("b")));
    assert_eq!(left, [("made".into(), Why::Changed)]);
}

#[test]
fn a_file_that_is_write_protected_now_stays() {
    use std::os::unix::fs::PermissionsExt;
    let mut here = Here::new();
    for (name, before) in [("old", kept("a")), ("made", Value::Null)] {
        here.change(name, before, "b");
        here.now(name, "b");
        let mode = PermissionsExt::from_mode(0o444);
        std::fs::set_permissions(here.at(name), mode).unwrap();
    }
    let (back, left) = here.told_of(1);
    assert_eq!(back, []);
    let why = || Why::Failed("it is write-protected".into());
    assert_eq!(left, [("made".into(), why()), ("old".into(), why())]);
}

/// Somebody was faster, and it started over.
#[test]
fn only_the_last_announcement_of_a_call_counts() {
    let mut here = Here::new();
    let request = here.call("Edit", json!({}));
    here.told(&request, "file", kept("a"), content("a+"));
    here.told(&request, "file", kept("theirs"), content("theirs+"));
    here.ends(&request, "ok");
    here.now("file", "theirs+");
    let (back, left) = here.told_of(1);
    assert_eq!(back, [("file".into(), short("theirs"))]);
    assert_eq!(left, []);
}

#[test]
fn what_else_happened_is_named() {
    let mut here = Here::new();
    let run = |command: &str| json!({ "command": command });
    here.runs("Run", run("before"), COMMAND_STARTED);
    let since = here.log.reader().snapshot_end() + 1;
    // Passed on by a gate: only the last one leads to something
    here.call("Run", run("cargo fmt"));
    here.runs("Run", run("cargo fmt"), COMMAND_STARTED);
    // The person said no
    let refused = here.call("Run", run("rm -rf build"));
    here.ends(&refused, "error");
    here.runs("Run", run("git commit"), COMMAND_STARTED);
    here.runs("ask", json!({"expert": "worker"}), STREAM_REQUESTED);
    here.call("ask", json!({"expert": "refused"}));
    let plan = here.plan(since);
    assert_eq!(here.commands(since), ["cargo fmt", "git commit"]);
    assert_eq!(plan.experts, 1);
}

/// Only those that were made for a file that is removed now.
#[test]
fn folders_go_with_the_new_files_that_were_in_them() {
    let mut here = Here::new();
    std::fs::create_dir_all(here.at("a/b")).unwrap();
    std::fs::create_dir(here.at("theirs")).unwrap();
    for (name, folders) in [
        (
            "a/b/file",
            json!([here.at("a"), here.at("a/b"), here.at("a/b/gone")]),
        ),
        // The person removed the file, and the folder is their own by now
        ("theirs/file", json!([here.at("theirs")])),
    ] {
        let mut change = json!({"call": "c", "path": here.at(name), "before": null,
            "after": content("n")});
        change["newDirectories"] = folders;
        let request = here.call("Write", json!({}));
        here.event(FILE_CHANGE, &[&request], change);
    }
    here.now("a/b/file", "n");
    assert_eq!(here.plan(1).directories, [here.at("a/b"), here.at("a")]);
}

/// Only then can it have another mode than it should.
#[test]
fn a_file_was_only_made_if_the_last_step_was_to_make_it() {
    let mut here = Here::new();
    for (name, before) in [("made", Value::Null), ("emptied", kept("a"))] {
        // It is removed first, so that there is something to go back to
        here.change(name, kept("old"), "a");
        if before.is_null() {
            here.change(name, kept("a"), "");
            here.now(name, "");
            std::fs::remove_file(here.at(name)).unwrap();
            let request = here.event(ce::USER_MESSAGE, &[], json!({"text": "x"})).id;
            let gone = json!({"path": here.at(name), "before": content(""), "after": null});
            here.event(FILE_RETURN, &[&request], gone);
            let files = json!([{"path": here.at(name), "done": true}]);
            here.event(UNDONE, &[&request], json!({ "files": files }));
        }
        let request = here.call("Write", json!({}));
        here.told(&request, name, before, content("whole"));
        here.now(name, "");
    }
    let plan = here.plan(1);
    let made: Vec<_> = plan.back.iter().map(|back| back.only_made).collect();
    assert_eq!(made, [false, true], "{plan:?}");
}

/// An undo that could not put a file right says so, like a call.
#[test]
fn a_file_that_an_undo_damaged_is_known_for_ours() {
    for (is_damaged, expected) in [(true, 1), (false, 0)] {
        let mut here = Here::new();
        here.change("file", kept("a"), "b");
        let request = here.event(ce::USER_MESSAGE, &[], json!({"text": "x"})).id;
        let back = json!({"path": here.at("file"), "before": kept("b"), "after": kept("a")});
        here.event(FILE_RETURN, &[&request], back);
        let mut file = json!({"path": here.at("file"), "done": false, "why": "w"});
        if is_damaged {
            file["damaged"] = json!(true);
        }
        here.event(UNDONE, &[&request], json!({"files": [file]}));
        here.now("file", "");
        assert_eq!(here.plan(1).back.len(), expected);
    }
}

/// A message can be sent while something runs. It has a receipt, if it goes to
/// the background, and an end.
#[test]
fn what_ran_already_counts_once_if_it_ended_later() {
    let mut here = Here::new();
    let mut began = Vec::new();
    for (tool, kind) in [
        ("Run", COMMAND_STARTED),
        ("ask", STREAM_REQUESTED),
        ("Run", COMMAND_STARTED),
    ] {
        let command = format!("{tool} {}", began.len());
        let call = here.call(tool, json!({ "command": command }));
        here.event(kind, &[&call], json!({}));
        began.push(call);
    }
    // One went to the background before, and only its end comes later
    let behind = here.call("Run", json!({"command": "Run 4"}));
    here.event(COMMAND_STARTED, &[&behind], json!({}));
    here.ends(&behind, "ok");
    // This one was refused, and is only answered later
    let refused = here.call("Run", json!({"command": "refused"}));
    here.ends(&began[2], "ok");
    let since = here.log.reader().snapshot_end() + 1;
    here.ends(&refused, "error");
    let wake = json!({"source": "s", "summary": "done"});
    here.event(ce::WAKE, &[&behind], wake.clone());
    for call in &began[..2] {
        here.ends(call, "ok");
        here.event(ce::WAKE, &[call], wake.clone());
        here.event(ce::WAKE, &[call], wake.clone());
    }
    here.runs("Run", json!({"command": "later"}), COMMAND_STARTED);
    let plan = here.plan(since);
    assert_eq!(here.commands(since), ["Run 0", "Run 4", "later"]);
    assert_eq!(plan.experts, 1);
}

fn arrival(from: &Path, is_new: bool, file: &str) -> Value {
    let done_since = DoneSince {
        files: vec![file.into()],
        commands: vec![Ran {
            call: file.into(),
            command: format!("for {file}"),
        }],
        experts: 0,
    };
    let from = from.to_path_buf();
    let arrival = Arrival {
        from,
        is_new,
        done_since,
    };
    json!({"channel": CHANNEL, "arrival": arrival})
}

/// It is no point to go back to, and each conversation knows its own.
#[test]
fn what_was_told_of_other_conversations_is_kept_apart() {
    let mut here = Here::new();
    here.event(ce::USER_MESSAGE, &[], json!({"text": "one"}));
    for (name, file) in [("first", "a"), ("second", "b")] {
        let told = arrival(&here.at(name), true, file);
        here.event(ce::EXTERNAL_INPUT, &[], told);
    }
    here.change("changed", kept("a"), "b");
    here.now("changed", "b");
    let points = points(&here.log.reader()).unwrap();
    assert_eq!(points.len(), 1, "{points:?}");
    assert_eq!(points[0].files, 1);
    let plan = here.plan(1);
    let files = |done: DoneSince| done.files;
    let changed = here.at("changed");
    let all = [PathBuf::from("a"), "b".into(), changed.clone()];
    assert_eq!(files(plan.done_since(false, None)), all);
    assert_eq!(files(plan.done_since(true, None)), all[..2]);
    let first = here.at("first");
    let but_first = plan.done_since(false, Some(&first));
    assert_eq!(but_first.files, all[1..]);
    assert_eq!(but_first.commands.len(), 1);
    assert_eq!(but_first.commands[0].command, "for b");
    // By another way it is the same ledger
    std::fs::write(&first, "").unwrap();
    std::os::unix::fs::symlink(&first, here.at("link")).unwrap();
    let link = here.at("link");
    assert_eq!(plan.done_since(false, Some(&link)), but_first);
    // One that goes back is as the model knows it, whoever told of it
    let told = arrival(&here.at("third"), true, changed.to_str().unwrap());
    here.event(ce::EXTERNAL_INPUT, &[], told);
    let plan = here.plan(1);
    assert!(files(plan.done_since(false, None)).contains(&changed));
    assert!(!files(plan.done_since(true, None)).contains(&changed));
}

/// The last one that it was made from, if that is still to be found.
#[test]
fn a_conversation_knows_where_it_came_from() {
    let base = tempfile::tempdir().unwrap();
    let base = base.path().canonicalize().unwrap();
    let at = |name: &str| base.join(name);
    let open = |name: &str| {
        let stream = name.strip_suffix(".ledger").unwrap();
        EventLog::open(ce::core_event_decls(), stream, Some(at(name))).unwrap()
    };
    let say = |log: &mut EventLog, payload: Value| {
        log.append(EventDraft::new(ce::EXTERNAL_INPUT, &[], payload), "ui")
            .unwrap();
    };
    let mut first = open("first.ledger");
    assert_eq!(came_from(&first.reader()).unwrap(), None);
    say(&mut first, arrival(&at("elsewhere.ledger"), true, "a"));
    let through = first.len() as u64;
    drop(first);
    drop(open("second.ledger"));
    EventLog::fork(&at("first.ledger"), through, &at("third.ledger"), "third").unwrap();
    let mut third = open("third.ledger");
    // What the first one was told is not its own, and is no longer there
    assert_eq!(
        came_from(&third.reader()).unwrap(),
        Some(at("first.ledger"))
    );
    // One that the person only came back from is not where it goes on from
    say(&mut third, arrival(&at("second.ledger"), false, "a"));
    assert_eq!(
        came_from(&third.reader()).unwrap(),
        Some(at("first.ledger"))
    );
    // All of them were in another folder then
    say(
        &mut third,
        arrival(Path::new("/moved/second.ledger"), true, "a"),
    );
    assert_eq!(
        came_from(&third.reader()).unwrap(),
        Some(at("second.ledger"))
    );
}

/// It is on record in both, if it ran when the message was sent.
#[test]
fn a_command_that_two_conversations_know_of_counts_once() {
    let ran = |call: &str| Ran {
        call: call.into(),
        command: "echo".into(),
    };
    let mut done = DoneSince {
        commands: vec![ran("1"), ran("2")],
        ..Default::default()
    };
    done.add(DoneSince {
        commands: vec![ran("2"), ran("3")],
        ..Default::default()
    });
    assert_eq!(done.commands, [ran("1"), ran("2"), ran("3")]);
}

/// A timer has begun it, and nobody has said anything.
#[test]
fn a_turn_without_a_message_makes_a_plan_old() {
    let mut here = Here::new();
    assert_eq!(newest_turn(&here.log.reader()).unwrap(), 0);
    let said = here.event(ce::USER_MESSAGE, &[], json!({"text": "x"})).seq;
    here.change("file", kept("a"), "b");
    assert_eq!(newest_turn(&here.log.reader()).unwrap(), said);
    let call = json!({"model": "m", "input": {"fingerprint": "f", "parts": []}});
    let call = here.event(ce::MODEL_CALL_STARTED, &[], call).seq;
    assert_eq!(newest_turn(&here.log.reader()).unwrap(), call);
}
