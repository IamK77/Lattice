//! Branches, on real files. What a branch shows is always compared with a plain
//! list of the events it should show.
use super::*;
use crate::{EventDraft, EventLog, EventTypeDecl};
use serde_json::json;

fn types() -> Vec<EventTypeDecl> {
    vec![EventTypeDecl::new("note", "").with_documents(&["text"])]
}

thread_local! {
    static CRASH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Called when a new branch is complete but not yet in its place.
pub(super) fn before_publishing() -> io::Result<()> {
    match CRASH.replace(false) {
        true => Err(io::Error::other("crashed on purpose")),
        false => Ok(()),
    }
}

/// Every event in a segment of its own, a few in each, or all in one.
const LIMITS: [u64; 3] = [1, 700, u64::MAX];

fn open(path: &Path, stream: &str, limit: u64) -> EventLog {
    EventLog::open_segmented(types(), stream, path.into(), limit).unwrap()
}

/// Add an event that refers to the one before it, if there is one.
fn note(log: &mut EventLog, text: &str) -> EventEnvelope {
    let before = log.reader().latest_id();
    let causes: Vec<&str> = before.iter().map(String::as_str).collect();
    log.append(
        EventDraft::new("note", &causes, json!({"text": text})),
        "me",
    )
    .unwrap()
}

fn grow(log: &mut EventLog, name: &str, count: usize) -> Vec<EventEnvelope> {
    (0..count)
        .map(|at| note(log, &format!("{name} {at}")))
        .collect()
}

fn texts(events: &[EventEnvelope]) -> Vec<serde_json::Value> {
    events
        .iter()
        .map(|event| serde_json::to_value(event).unwrap())
        .collect()
}

/// Every way of reading shows exactly these events.
fn shows(log: &EventLog, wanted: &[EventEnvelope]) {
    let reader = log.reader();
    assert_eq!(reader.len(), wanted.len());
    assert_eq!(texts(&reader.replay(1).unwrap()), texts(wanted));
    for (at, event) in wanted.iter().enumerate() {
        assert_eq!(event.seq, at as u64 + 1);
        let found = reader.get(&event.id).unwrap().expect("by its id");
        assert_eq!(texts(&[found]), texts(std::slice::from_ref(event)));
    }
    let mut back = Vec::new();
    let _: Option<()> = reader
        .scan_back(|event, _| {
            back.push(event.id.clone());
            Ok(None)
        })
        .unwrap();
    back.reverse();
    assert!(back.iter().eq(wanted.iter().map(|event| &event.id)));
    for before in 1..=wanted.len() as u64 + 1 {
        let page = reader.page_before(before, 3, u64::MAX).unwrap();
        let end = before as usize - 1;
        let page: Vec<_> = page.iter().map(|event| event.id.clone()).collect();
        let shown = wanted[end.saturating_sub(3)..end].iter();
        assert!(
            page.iter().eq(shown.map(|event| &event.id)),
            "before {before}"
        );
    }
}

/// The hash of every prefix.
fn prefixes(path: &Path) -> Vec<[u8; 32]> {
    let ledger = Ledger::snapshot(path).unwrap();
    let all = 0..=ledger.count();
    all.map(|through| ledger.prefix_digest(through).unwrap())
        .collect()
}

fn files(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let entries = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path());
    let files = entries.filter(|path| path.is_file());
    files
        .map(|path| (path.clone(), fs::read(path).unwrap()))
        .collect()
}

struct Place(tempfile::TempDir);
impl Place {
    fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    fn at(&self, name: &str) -> PathBuf {
        self.0.path().join(format!("{name}.ledger"))
    }
}

#[test]
fn a_branch_from_any_event_shows_the_shared_history_and_then_its_own() {
    for limit in LIMITS {
        let place = Place::new();
        let mut parent = open(&place.at("parent"), "parent", limit);
        let shared = grow(&mut parent, "shared", 9);
        for through in 1..=9 {
            let (name, path) = (format!("b{through}"), place.at(&format!("b{through}")));
            EventLog::fork(&place.at("parent"), through, &path, &name).unwrap();
            let mut wanted = shared[..through as usize].to_vec();
            let mut branch = open(&path, &name, limit);
            shows(&branch, &wanted);
            let own = grow(&mut branch, &name, 4);
            assert!(own.iter().all(|event| event.stream == name));
            wanted.extend(own);
            shows(&branch, &wanted);
            drop(branch);
            shows(&open(&path, &name, limit), &wanted);
            Ledger::verify_path(&path).unwrap();
        }
        // Not one of them left a trace in it.
        shows(&parent, &shared);
    }
}

#[test]
fn branches_and_their_parent_go_on_without_seeing_each_other() {
    for limit in LIMITS {
        let place = Place::new();
        let mut parent = open(&place.at("parent"), "parent", limit);
        let mut old = grow(&mut parent, "shared", 5);
        EventLog::fork(&place.at("parent"), 3, &place.at("a"), "a").unwrap();
        EventLog::fork(&place.at("parent"), 3, &place.at("b"), "b").unwrap();
        let mut a = open(&place.at("a"), "a", limit);
        let mut b = open(&place.at("b"), "b", limit);
        let (mut in_a, mut in_b) = (old[..3].to_vec(), old[..3].to_vec());
        for _ in 0..3 {
            old.extend(grow(&mut parent, "parent", 2));
            in_a.extend(grow(&mut a, "a", 2));
            in_b.extend(grow(&mut b, "b", 2));
        }
        let reopened = open_all(&place, limit, [parent, a, b]);
        for (log, wanted) in reopened.iter().zip([&old, &in_a, &in_b]) {
            shows(log, wanted);
        }
        // An event from after the branch point is unknown here, also as a cause.
        let mut a = reopened.into_iter().nth(1).unwrap();
        for foreign in [&old[3], &in_b[3]] {
            assert!(!a.contains_id(&foreign.id).unwrap());
            let draft = EventDraft::new("note", &[&foreign.id], json!({}));
            let refused = a.append(draft, "me").unwrap_err().to_string();
            assert!(refused.contains(&foreign.id), "{refused}");
        }
        let draft = EventDraft::new("note", &[&old[0].id], json!({}));
        assert_eq!(a.append(draft, "me").unwrap().seq, in_a.len() as u64 + 1);
    }
}

fn open_all(place: &Place, limit: u64, logs: [EventLog; 3]) -> Vec<EventLog> {
    drop(logs);
    let names = ["parent", "a", "b"].iter();
    names
        .map(|name| open(&place.at(name), name, limit))
        .collect()
}

#[test]
fn branches_of_branches_reach_the_ledger_that_holds_the_event() {
    let place = Place::new();
    let mut wanted = grow(&mut open(&place.at("s0"), "s0", 700), "s0", 4);
    for level in 1..40 {
        let (above, name) = (format!("s{}", level - 1), format!("s{level}"));
        let through = wanted.len() as u64;
        EventLog::fork(&place.at(&above), through, &place.at(&name), &name).unwrap();
        wanted.push(note(&mut open(&place.at(&name), &name, 700), &name));
    }
    let last = open(&place.at("s39"), "s39", 700);
    shows(&last, &wanted);
    // A level per re-roll adds up, and a process may only have so many files open.
    drop(last);
    let last = Ledger::snapshot(&place.at("s39")).unwrap();
    assert_eq!(last.levels().count(), 40);
    assert!(last
        .levels()
        .skip(1)
        .all(|level| level.active.is_none() && level.lease.is_none()));
    // Event 2 belongs to the first ledger, wherever one asks for it.
    EventLog::fork(&place.at("s39"), 2, &place.at("early"), "early").unwrap();
    let point = EventLog::branch_point(&place.at("early")).unwrap().unwrap();
    assert_eq!((point.stream.as_str(), point.through), ("s0", 2));
    assert_eq!(
        fs::canonicalize(point.path).unwrap(),
        fs::canonicalize(place.at("s0")).unwrap()
    );
    shows(&open(&place.at("early"), "early", 700), &wanted[..2]);
    assert_eq!(EventLog::branch_point(&place.at("s0")).unwrap(), None);
}

#[test]
fn shared_positions_have_the_same_prefix_hash() {
    for limit in LIMITS {
        let place = Place::new();
        let mut parent = open(&place.at("parent"), "parent", limit);
        grow(&mut parent, "shared", 6);
        EventLog::fork(&place.at("parent"), 4, &place.at("branch"), "branch").unwrap();
        grow(&mut open(&place.at("branch"), "branch", limit), "own", 3);
        drop(parent);
        let (parent, branch) = (prefixes(&place.at("parent")), prefixes(&place.at("branch")));
        assert_eq!(parent[..=4], branch[..=4]);
        assert!(parent[5..].iter().all(|hash| !branch.contains(hash)));
    }
}

#[test]
fn an_ancestor_is_only_read_even_if_its_indexes_are_gone() {
    let place = Place::new();
    let mut parent = open(&place.at("parent"), "parent", 700);
    let shared = grow(&mut parent, "shared", 12);
    EventLog::fork(&place.at("parent"), 9, &place.at("branch"), "branch").unwrap();
    drop(parent);
    let mut damaged = 0;
    for path in files(&place.at("parent")).keys() {
        let name = path.file_name().unwrap().to_string_lossy();
        if name != "catalog.json" && !name.ends_with(".jsonl") && !name.starts_with('.') {
            fs::write(path, "damaged").unwrap();
            damaged += 1;
        }
    }
    assert!(damaged > 0);
    // Somebody is in the middle of writing the next event.
    let active = files(&place.at("parent"))
        .into_keys()
        .filter(|path| path.extension().is_some_and(|kind| kind == "jsonl"))
        .max();
    let mut active = OpenOptions::new()
        .append(true)
        .open(active.unwrap())
        .unwrap();
    active.write_all(b"{\"v\":1,\"id\":\"ev_13").unwrap();
    let before = files(&place.at("parent"));
    let mut branch = open(&place.at("branch"), "branch", 700);
    let mut wanted = shared[..9].to_vec();
    wanted.extend(grow(&mut branch, "own", 3));
    shows(&branch, &wanted);
    EventLog::fork(&place.at("parent"), 12, &place.at("late"), "late").unwrap();
    shows(&open(&place.at("late"), "late", 700), &shared);
    assert_eq!(files(&place.at("parent")), before);
}

#[test]
fn a_branch_without_its_history_says_so() {
    let place = Place::new();
    grow(&mut open(&place.at("parent"), "parent", 700), "shared", 5);
    grow(&mut open(&place.at("other"), "parent", 700), "other", 5);
    EventLog::fork(&place.at("parent"), 4, &place.at("branch"), "branch").unwrap();
    let problem = || {
        let opened = EventLog::open_segmented(types(), "branch", place.at("branch"), 700);
        opened.map(|_| ()).unwrap_err().to_string()
    };
    let hidden = place.at("hidden");
    fs::rename(place.at("parent"), &hidden).unwrap();
    assert!(problem().contains("cannot read"), "{}", problem());
    fs::rename(place.at("other"), place.at("parent")).unwrap();
    assert!(
        problem().contains("no longer holds the history"),
        "{}",
        problem()
    );
    fs::rename(place.at("parent"), place.at("other")).unwrap();
    grow(&mut open(&place.at("parent"), "parent", 700), "shared", 2);
    assert!(problem().contains("ends at event 2"), "{}", problem());
    fs::remove_dir_all(place.at("parent")).unwrap();
    grow(&mut open(&place.at("parent"), "stranger", 700), "shared", 5);
    assert!(problem().contains("is not the ledger"), "{}", problem());
    fs::remove_dir_all(place.at("parent")).unwrap();
    fs::rename(hidden, place.at("parent")).unwrap();
    open(&place.at("branch"), "branch", 700);
}

#[test]
fn a_directory_of_ledgers_can_be_moved_as_a_whole() {
    let place = Place::new();
    let home = place.0.path().join("before");
    fs::create_dir_all(home.join("one")).unwrap();
    fs::create_dir_all(home.join("two/deeper")).unwrap();
    let shared = grow(&mut open(&home.join("one/p.ledger"), "p", 700), "shared", 3);
    let branches = ["one/b.ledger", "two/b.ledger", "two/deeper/b.ledger"];
    for (through, branch) in [3, 2, 1].into_iter().zip(branches) {
        let name = format!("b{through}");
        EventLog::fork(
            &home.join("one/p.ledger"),
            through,
            &home.join(branch),
            &name,
        )
        .unwrap();
    }
    let moved = place.0.path().join("after");
    fs::rename(&home, &moved).unwrap();
    // Also when it is reached through a link from somewhere else.
    let link = place.0.path().join("a-link");
    std::os::unix::fs::symlink(moved.join("two/deeper"), &link).unwrap();
    for (through, branch) in [3, 2, 1].into_iter().zip(branches) {
        let name = format!("b{through}");
        shows(&open(&moved.join(branch), &name, 700), &shared[..through]);
    }
    shows(&open(&link.join("b.ledger"), "b1", 700), &shared[..1]);
}

#[test]
fn a_fork_that_is_refused_leaves_nothing_behind() {
    let place = Place::new();
    let mut parent = open(&place.at("parent"), "parent", 700);
    grow(&mut parent, "shared", 5);
    EventLog::fork(&place.at("parent"), 3, &place.at("branch"), "branch").unwrap();
    let there = |place: &Place| {
        let entries = fs::read_dir(place.0.path()).unwrap();
        let mut names: Vec<_> = entries.map(|entry| entry.unwrap().file_name()).collect();
        names.sort();
        names
    };
    let before = there(&place);
    let fork = |from: &str, through, to: &str, stream: &str| {
        let forked = EventLog::fork(&place.at(from), through, &place.at(to), stream);
        forked.unwrap_err().to_string()
    };
    assert!(fork("parent", 0, "new", "new").contains("at least one event"));
    assert!(fork("parent", 6, "new", "new").contains("ends at event 5"));
    assert!(fork("parent", 3, "branch", "new").contains("already exists"));
    assert!(fork("parent", 3, "new", "parent").contains("stream id"));
    assert!(fork("branch", 2, "new", "parent").contains("stream id"));
    assert!(fork("missing", 2, "new", "new").contains("No such file"));
    // An error, or a crash, at the last moment.
    CRASH.set(true);
    assert!(fork("parent", 3, "new", "new").contains("on purpose"));
    assert_eq!(there(&place), before);
    let left = place.0.path().join(".lattice-fork-left/ledger");
    fs::create_dir_all(&left).unwrap();
    EventLog::fork(&place.at("parent"), 3, &place.at("new"), "new").unwrap();
    assert_eq!(open(&place.at("new"), "new", 700).len(), 3);
}

#[test]
fn only_a_branch_has_a_catalog_that_older_versions_refuse() {
    let place = Place::new();
    let mut parent = open(&place.at("parent"), "parent", 1);
    grow(&mut parent, "shared", 3);
    EventLog::fork(&place.at("parent"), 2, &place.at("branch"), "branch").unwrap();
    grow(&mut open(&place.at("branch"), "branch", 1), "own", 3);
    let catalog = |name: &str| -> serde_json::Value {
        let text = fs::read(place.at(name).join("catalog.json")).unwrap();
        serde_json::from_slice(&text).unwrap()
    };
    assert_eq!(catalog("parent")["version"], 2);
    assert!(catalog("parent").get("base").is_none());
    // They accept 1 and 2, and no field they do not know.
    assert_eq!(catalog("branch")["version"], 3);
    assert_eq!(catalog("branch")["base"]["path"], "../parent.ledger");
}

#[test]
fn documents_of_the_shared_history_are_found_from_the_branch() {
    let place = Place::new();
    let mut parent = open(&place.at("parent"), "parent", 700);
    let long = |what: &str| format!("{what} ").repeat(2000);
    let shared = note(&mut parent, &long("shared"));
    EventLog::fork(&place.at("parent"), 1, &place.at("branch"), "branch").unwrap();
    let theirs = note(&mut parent, &long("theirs"));
    let ours = note(&mut open(&place.at("branch"), "branch", 700), &long("ours"));
    drop(parent);
    let read = |event: &EventEnvelope, name: &str| {
        let log = open(&place.at(name), name, 700);
        crate::contracts::document::resolve(&event.payload["text"], log.reader().shelves().as_ref())
    };
    assert_eq!(read(&shared, "branch").unwrap(), long("shared"));
    assert_eq!(read(&ours, "branch").unwrap(), long("ours"));
    // Both are called ev_2-text.txt. A lost one is not replaced by the other.
    assert_eq!(ours.payload["text"]["file"], theirs.payload["text"]["file"]);
    fs::remove_dir_all(place.at("branch").join("documents")).unwrap();
    assert!(read(&ours, "branch").is_err());
    assert_eq!(read(&shared, "branch").unwrap(), long("shared"));
    // One that is lost is missed where it was.
    fs::remove_dir_all(place.at("parent").join("documents")).unwrap();
    let missing = read(&shared, "branch").unwrap_err();
    assert!(missing.contains("parent.ledger"), "{missing}");
}

#[test]
fn damage_after_the_branch_point_does_not_matter() {
    let place = Place::new();
    let shared = grow(&mut open(&place.at("parent"), "parent", 1), "shared", 6);
    let segment = place.at("parent").join(format!("{:020}.jsonl", 4));
    let length = fs::metadata(&segment).unwrap().len() as usize;
    fs::write(&segment, "x".repeat(length)).unwrap();
    for path in files(&place.at("parent")).keys() {
        let name = path.file_name().unwrap().to_string_lossy();
        if name.starts_with(&format!("{:020}.", 4)) && !name.ends_with(".jsonl") {
            fs::remove_file(path).unwrap();
        }
    }
    let branch = |through: u64| {
        let name = format!("b{through}");
        EventLog::fork(&place.at("parent"), through, &place.at(&name), &name)?;
        EventLog::open_segmented(types(), name.as_str(), place.at(&name), 1)
    };
    shows(&branch(4).unwrap(), &shared[..4]);
    assert!(branch(5).is_err());
}

#[test]
fn a_fork_from_a_branch_checks_every_ancestor() {
    for stranger in ["parent", "stranger"] {
        let place = Place::new();
        grow(&mut open(&place.at("parent"), "parent", 700), "shared", 5);
        EventLog::fork(&place.at("parent"), 4, &place.at("branch"), "branch").unwrap();
        fs::remove_dir_all(place.at("parent")).unwrap();
        grow(&mut open(&place.at("parent"), stranger, 700), "other", 5);
        for through in [2, 4] {
            let new = place.at("new");
            let forked = EventLog::fork(&place.at("branch"), through, &new, "new");
            assert!(forked.is_err(), "{stranger} {through}");
            assert!(!new.exists());
        }
    }
}

#[test]
fn a_ledger_that_seems_to_branch_from_itself_is_refused() {
    let place = Place::new();
    grow(&mut open(&place.at("a"), "a", 700), "shared", 3);
    EventLog::fork(&place.at("a"), 3, &place.at("b"), "b").unwrap();
    fs::rename(place.at("a"), place.at("away")).unwrap();
    fs::rename(place.at("b"), place.at("a")).unwrap();
    let forked = EventLog::fork(&place.at("a"), 1, &place.at("new"), "new");
    assert!(forked
        .unwrap_err()
        .to_string()
        .contains("is not the ledger"));
    assert!(EventLog::open(types(), "b", Some(place.at("a"))).is_err());
}

#[test]
fn a_history_knows_which_events_are_part_of_it() {
    let place = Place::new();
    let mut parent = open(&place.at("parent"), "parent", 700);
    grow(&mut parent, "shared", 5);
    EventLog::fork(&place.at("parent"), 4, &place.at("a"), "a").unwrap();
    grow(&mut open(&place.at("a"), "a", 700), "own", 3);
    EventLog::fork(&place.at("a"), 6, &place.at("b"), "b").unwrap();
    grow(&mut open(&place.at("b"), "b", 700), "last", 1);
    let reader = open(&place.at("b"), "b", 700).reader();
    let held = [("parent", 1), ("parent", 4), ("a", 5), ("a", 6), ("b", 7)];
    for (stream, seq) in held {
        assert!(reader.holds(stream, seq).unwrap(), "{stream} {seq}");
    }
    for (stream, seq) in [
        ("parent", 5),
        ("a", 0),
        ("a", 4),
        ("a", 7),
        ("b", 6),
        ("b", 8),
        ("x", 1),
    ] {
        assert!(!reader.holds(stream, seq).unwrap(), "{stream} {seq}");
    }
    assert!(!parent.reader().holds("a", 5).unwrap());
}
