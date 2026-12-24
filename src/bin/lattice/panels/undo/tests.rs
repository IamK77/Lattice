use super::*;
use lattice::undo::{Back, Content, Left, What, Why};
use serde_json::json;
use std::path::PathBuf;

fn now() -> ZonedDateTime {
    let at: Timestamp = "2026-12-24T15:00:00Z".parse().unwrap();
    at.to_zoned_datetime(TimeZone::fixed(jiff::tz::offset(8)))
}

fn said(text: &str, time: &str, files: usize) -> Point {
    let text = text.to_string();
    let images = vec![];
    Point {
        seq: 1,
        time: time.into(),
        what: What::Said { text, images },
        files,
    }
}

fn panel(stage: UndoStage) -> UndoPanel {
    UndoPanel {
        stage,
        points: vec![
            said("also\nthe tests", "2026-12-24T14:32:05.120Z", 4),
            Point {
                what: What::Undone {
                    before: "rework the parser".into(),
                },
                ..said("", "2026-12-24T01:20:00.000Z", 1)
            },
            said("look at 这个模块", "2026-11-02T06:05:00.000Z", 0),
            said("", "2025-11-02T06:05:00.000Z", 1),
        ],
        ..Default::default()
    }
}

fn text(panel: &UndoPanel, width: usize) -> String {
    let rows = render(Some(panel), "/work", &now(), width);
    let rows = rows
        .iter()
        .map(|row| row.to_string().trim_end().to_string());
    rows.collect::<Vec<_>>().join("\n")
}

fn state(text: &str) -> lattice::undo::State {
    Some(Content {
        sha256: text.into(),
        bytes: 1,
        mode: None,
    })
}

fn plan() -> Plan {
    let back = |path: &str, to| Back {
        path: path.into(),
        from: state("ours"),
        to,
        only_made: false,
    };
    Plan {
        back: vec![
            back("/work/src/a.rs", state("old")),
            back("/elsewhere/b\u{1b}[2J\nc", state("old")),
            back("/work/new/new.rs", None),
        ],
        left: vec![Left {
            path: PathBuf::from("/work/src/lib.rs"),
            why: Why::Changed,
        }],
        directories: vec!["/work/new".into()],
        commands: vec!["cargo fmt".into(), "cat <<E\n\u{1b}[2J\nE".into()],
        experts: 2,
    }
}

#[test]
fn the_points_say_when_what_and_how_many_files() {
    let mut panel = panel(UndoStage::Choosing);
    let expected = "  Undo
  Take back what Write and Edit changed. Since when?

  > 22:32             also the tests                4 files
    09:20             Undo: rework the parser        1 file
    11-02 14:05       look at 这个模块
    2025-11-02 14:05  a message without text         1 file";
    assert_eq!(text(&panel, 61), expected);
    // The one that is chosen is on screen, however many there are
    panel.points = (0..40)
        .map(|n| said(&format!("number {n}"), "2026-12-24T14:32:05.120Z", 1))
        .collect();
    panel.selected = 25;
    let shown = text(&panel, 61);
    assert!(shown.contains("> 22:32  number 25"), "{shown}");
    assert!(!shown.contains("number 5 "), "{shown}");
    assert!(shown.ends_with("  9 more before that"), "{shown}");
    panel.selected = 39;
    assert!(text(&panel, 61).contains("> 22:32  number 39"));
}

#[test]
fn before_the_yes_it_says_what_goes_back_and_what_does_not() {
    let expected = r"  Undo
  What happens if you go back to before “also the tests”:

  2 files go back to what was in them before Write and Edit changed them
    src/a.rs
    /elsewhere/b\u{1b}[2J\u{a}c
  1 new file is removed
    new/new.rs
  1 folder made for new files is removed, if nothing else is in it
    new

  1 file stays as now
    src/lib.rs
      somebody else changed it

  2 commands ran since then. What they changed, sent or installed stays
    cargo fmt
    cat <<E\u{a}\u{1b}[2J\u{a}E

  2 experts worked since then. What they changed stays";
    assert_eq!(text(&panel(UndoStage::Confirming(plan())), 80), expected);
    let nothing = text(&panel(UndoStage::Confirming(Plan::default())), 80);
    assert!(nothing.ends_with("No file goes back."), "{nothing}");
}

/// Whoever says yes can read all of it, however many files there are and
/// however long their names.
#[test]
fn nothing_is_cut_off_before_the_yes() {
    let mut many = plan();
    many.back = (0..200)
        .map(|n| Back {
            path: format!("/work/{}/{n:03}.rs", "folder/".repeat(12)).into(),
            from: state("ours"),
            to: None,
            only_made: false,
        })
        .collect();
    many.left[0].why = Why::Unclear(Some(format!("/{}/end", "x".repeat(150)).into()));
    let shown = text(&panel(UndoStage::Confirming(many)), 60);
    let joined: String = shown.lines().map(str::trim).collect();
    for n in 0..200 {
        assert!(joined.contains(&format!("/{n:03}.rs")), "{n}");
    }
    assert!(joined.contains("xx/end"), "{joined}");
}

#[test]
fn afterwards_it_says_what_became_of_it() {
    let done = json!({"files": [
        {"path": "/work/a", "done": true},
        {"path": "/work/n/b", "done": true, "removed": true},
        {"path": "/work/c", "done": false, "why": "somebody else changed it"},
    ], "directories": ["/work/n"]});
    let shown = text(&panel(UndoStage::Done(done)), 80);
    for expected in [
        "Went back to before “also the tests”\n",
        "2 files went back.\n    a\n    n/b (removed)\n",
        "1 folder removed.\n    n\n",
        "1 file stayed as before\n    c\n      somebody else changed it\n",
        "to be taken back itself",
    ] {
        assert!(shown.contains(expected), "no {expected:?} in {shown}");
    }
    for nothing in [
        json!({"files": [], "error": "x may not ask for this"}),
        json!({"files": [{"path": "/work/c", "done": false, "why": "w"}]}),
    ] {
        let shown = text(&panel(UndoStage::Done(nothing)), 80);
        assert!(shown.contains("Nothing went back\n"), "{shown}");
        assert!(!shown.contains("Went back"), "{shown}");
    }
    let folders = json!({"files": [], "directories": ["/work/n"]});
    let shown = text(&panel(UndoStage::Done(folders)), 80);
    assert!(
        shown.contains("Only folders were left to remove\n"),
        "{shown}"
    );
    assert!(
        shown.contains("1 folder removed.") && !shown.contains("0 files"),
        "{shown}"
    );
    let mut problem = panel(UndoStage::Choosing);
    problem.problem = Some("cannot be read".into());
    assert!(text(&problem, 80).contains("cannot be read"));
}

#[test]
fn every_row_fits() {
    for width in 0..130 {
        for stage in [
            UndoStage::Reading,
            UndoStage::Choosing,
            UndoStage::Confirming(plan()),
        ] {
            for row in render(Some(&panel(stage)), "/work", &now(), width) {
                let row = row.to_string();
                assert!(wrap::str_cols(&row) <= width.max(1), "{width}: {row:?}");
                assert!(!row.contains('\u{1b}'));
            }
        }
    }
}

#[test]
fn what_an_undo_had_removed_comes_back() {
    let mut panel = panel(UndoStage::Confirming(Plan {
        back: vec![
            Back {
                path: "/work/again".into(),
                from: None,
                to: state("ours"),
                only_made: false,
            },
            Back {
                path: "/work/changed".into(),
                from: state("old"),
                to: state("ours"),
                only_made: false,
            },
        ],
        ..Default::default()
    }));
    panel.selected = 1;
    let shown = text(&panel, 80);
    for expected in [
        "1 file goes back to what was in it before that undo\n    changed\n",
        "1 file comes back that is not there now\n    again",
    ] {
        assert!(shown.contains(expected), "no {expected:?} in {shown}");
    }
}
