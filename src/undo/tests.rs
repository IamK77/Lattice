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
    assert_eq!(plan.commands, ["cargo fmt", "git commit"]);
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
