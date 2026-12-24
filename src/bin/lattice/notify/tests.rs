use super::*;
use ratatui::crossterm::event::{KeyCode, KeyEvent};

fn asks(id: &str) -> Standing {
    Standing {
        asks: Some(id.into()),
        ..Standing::default()
    }
}

fn ended(turn: usize, outcome: Outcome) -> Standing {
    Standing {
        ended: Some((turn, outcome)),
        ..Standing::default()
    }
}

/// A watch that already knows an empty conversation.
fn watch(way: Way, start: Instant) -> Watch {
    let mut watch = Watch::new(way, start);
    assert_eq!(watch.look("main", Standing::default(), start), None);
    watch
}

#[test]
fn it_tells_once_and_only_a_person_who_left() {
    let start = Instant::now();
    let mut here = watch(Way::System, start);
    let hour = start + Duration::from_secs(3600);
    // The window has the focus, however long nobody touched it.
    assert_eq!(here.look("main", ended(1, Outcome::Done), hour), None);
    assert_eq!(here.look("main", asks("q1"), hour), None);
    // Leaving with the card in sight: it has been seen.
    here.event(&Event::FocusLost, hour);
    assert_eq!(here.look("main", asks("q1"), hour), None);

    assert_eq!(here.look("main", asks("q2"), hour), Some(News::Asks));
    for _ in 0..100 {
        assert_eq!(here.look("main", asks("q2"), hour), None, "only once");
    }
    let done = ended(2, Outcome::Done);
    assert_eq!(here.look("main", done.clone(), hour), Some(News::Finished));
    assert_eq!(here.look("main", done, hour), None);
    // Something runs that is no turn, and then the next turn.
    assert_eq!(here.look("main", Standing::default(), hour), None);
    let done = ended(2, Outcome::Done);
    assert_eq!(here.look("main", done, hour), None, "still the same turn");
    let failed = ended(3, Outcome::Failed);
    assert_eq!(here.look("main", failed, hour), Some(News::Failed));

    here.event(&Event::FocusGained, hour);
    assert_eq!(here.look("main", ended(4, Outcome::Done), hour), None);
}

#[test]
fn a_turn_stopped_by_hand_is_no_news() {
    let start = Instant::now();
    for (outcome, news) in [
        // Stopped by something else, such as a model that is gone.
        (Outcome::Interrupted, News::Failed),
        (Outcome::Done, News::Finished),
        (Outcome::Failed, News::Failed),
        (Outcome::TimedOut, News::Failed),
        (Outcome::Stopped, News::Failed),
    ] {
        for by_hand in [false, true] {
            let mut watch = watch(Way::System, start);
            watch.event(&Event::FocusLost, start);
            let stands = Standing {
                by_hand,
                ..ended(1, outcome)
            };
            let expected = (!by_hand).then_some(news);
            assert_eq!(watch.look("main", stands, start), expected, "{outcome:?}");
        }
    }
}

/// From the ledger to the terminal, with all that is between them.
#[test]
fn what_a_conversation_records_reaches_the_terminal() {
    use crate::terminal_host::Ui;
    use lattice::{core_events as ce, EventEnvelope};
    use serde_json::json;
    let start = Instant::now();
    let dir = tempfile::tempdir().unwrap();
    let preferences = dir.path().join("preferences.json");
    let mut watch = Watch::new(Way::System, start);
    watch.event(&Event::FocusLost, start);
    let mut ui = Ui::replayed(&[]);
    let mut seq = 0;
    let mut told = |ui: &mut Ui, events: &[(&str, Option<u64>, serde_json::Value)]| {
        let base = seq;
        for (kind, cause, payload) in events {
            seq += 1;
            let event = EventEnvelope {
                v: 1,
                id: format!("e{seq}"),
                seq,
                stream: "main".into(),
                time: "t".into(),
                event_type: kind.to_string(),
                source: "test".into(),
                causes: cause.iter().map(|at| format!("e{}", base + at)).collect(),
                origin: None,
                reason: None,
                payload: payload.clone(),
            };
            ui.absorb(&event, seq as usize);
        }
        let turns = &ui.domain.turns;
        let stands = Standing {
            asks: ui.domain.authorizations.next().map(str::to_string),
            ended: turns.outcome(),
            by_hand: turns.by_hand(),
        };
        let mut out = Vec::new();
        let one = std::iter::once(("main", stands));
        call(
            &mut watch,
            one,
            start,
            Some(&preferences),
            "/shop",
            &mut out,
        )
        .unwrap();
        String::from_utf8(out).unwrap()
    };
    let ask = (ce::USER_MESSAGE, None, json!({"text": "go"}));
    let started = (ce::MODEL_CALL_STARTED, Some(1), json!({}));
    let answer = |status: &str| (ce::MODEL_CALL_COMPLETED, Some(2), json!({"status": status}));
    let end = |cause| (ce::TURN_COMPLETED, Some(cause), json!({}));
    assert_eq!(told(&mut ui, &[]), "", "the first look");
    let turn = [ask.clone(), started.clone(), answer("ok"), end(3)];
    assert_eq!(told(&mut ui, &turn[..3]), "", "still running");
    assert_eq!(told(&mut ui, &[]), "");
    assert_eq!(told(&mut ui, &turn), "\x1b]9;Lattice finished — shop\x1b\\");
    assert_eq!(told(&mut ui, &[]), "", "once");
    let failed = [ask.clone(), started.clone(), answer("error"), end(3)];
    assert_eq!(
        told(&mut ui, &failed),
        "\x1b]9;Lattice stopped with an error — shop\x1b\\"
    );
    // Esc stops a command; the model answers all the same.
    let esc = (ce::INTERRUPTED, None, json!({"by": "user"}));
    let stopped = [ask.clone(), started.clone(), esc, answer("ok"), end(4)];
    assert_eq!(told(&mut ui, &stopped), "");
    // The next turn is a new one.
    assert!(told(&mut ui, &turn).contains("finished"));
    std::fs::write(&preferences, r#"{"notify":false}"#).unwrap();
    assert_eq!(told(&mut ui, &turn), "", "turned off");
}

#[test]
fn what_happened_before_a_conversation_was_opened_is_not_told() {
    let start = Instant::now();
    let mut watch = Watch::new(Way::System, start);
    watch.event(&Event::FocusLost, start);
    let old = Standing {
        asks: Some("old".into()),
        ended: Some((7, Outcome::Done)),
        by_hand: false,
    };
    assert_eq!(watch.look("main", old.clone(), start), None);
    assert_eq!(watch.look("main", old, start), None);
    // Each conversation is judged by itself.
    assert_eq!(watch.look("side", Standing::default(), start), None);
    assert_eq!(watch.look("side", asks("new"), start), Some(News::Asks));
}

#[test]
fn without_a_report_of_the_focus_half_a_minute_without_a_key_counts() {
    let start = Instant::now();
    let after = |seconds| start + Duration::from_secs(seconds);
    let mut watch = watch(Way::Bell, start);
    watch.event(&Event::Key(KeyEvent::from(KeyCode::Enter)), after(10));
    // Ended while the person was probably still there.
    assert_eq!(watch.look("main", ended(1, Outcome::Done), after(20)), None);
    assert_eq!(watch.look("main", ended(1, Outcome::Done), after(99)), None);

    // A question goes on waiting, so it is told when nobody came.
    watch.event(&Event::Key(KeyEvent::from(KeyCode::Enter)), after(100));
    assert_eq!(watch.look("main", asks("q"), after(110)), None);
    assert_eq!(watch.look("main", asks("q"), after(129)), None);
    assert_eq!(watch.look("main", asks("q"), after(130)), Some(News::Asks));
    assert_eq!(watch.look("main", asks("q"), after(200)), None);

    // The first report settles it: from now on the window says so itself.
    watch.event(&Event::FocusGained, after(200));
    let done = ended(2, Outcome::Done);
    assert_eq!(watch.look("main", done, after(900)), None);
}

/// Somebody who only watches does not press keys.
#[test]
fn the_terminal_of_macos_is_believed_only_if_it_reports_the_focus() {
    let start = Instant::now();
    let hour = start + Duration::from_secs(3600);
    let done = ended(1, Outcome::Done);
    for (reports_focus, expected) in [(true, None), (false, Some(News::Finished))] {
        let mut watch = watch(Way::Mac { reports_focus }, start);
        assert_eq!(watch.look("main", done.clone(), hour), expected);
        watch.event(&Event::FocusLost, hour);
        let next = ended(2, Outcome::Done);
        assert_eq!(watch.look("main", next, hour), Some(News::Finished));
    }
}

#[test]
fn the_terminal_is_told_apart_by_its_variables() {
    let way = |set: &[(&str, &str)]| {
        Way::of(|name| {
            let found = set.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| value.to_string())
        })
    };
    for set in [
        ("TERM_PROGRAM", "iTerm.app"),
        ("TERM_PROGRAM", "ghostty"),
        ("TERM_PROGRAM", "WezTerm"),
        ("TERM", "xterm-kitty"),
        ("TERM", "xterm-ghostty"),
    ] {
        assert_eq!(way(&[set]), Way::System, "{set:?}");
        assert_eq!(way(&[set, ("TMUX", "/tmp/x,1,0")]), Way::Bell, "{set:?}");
        assert_eq!(way(&[set, ("TMUX", "")]), Way::System, "{set:?}");
    }
    let apple = ("TERM_PROGRAM", "Apple_Terminal");
    let version = |version| way(&[apple, ("TERM_PROGRAM_VERSION", version)]);
    let mac = |reports_focus| match cfg!(target_os = "macos") {
        true => Way::Mac { reports_focus },
        false => Way::Bell,
    };
    for (known, reports_focus) in [
        ("470", true),
        ("471.1", true),
        ("455.1", false),
        ("", false),
    ] {
        assert_eq!(version(known), mac(reports_focus), "{known}");
    }
    assert_eq!(way(&[apple]), mac(false));
    for elsewhere in ["SSH_TTY", "SSH_CONNECTION"] {
        assert_eq!(way(&[apple, (elsewhere, "x")]), Way::Bell, "{elsewhere}");
    }
    // The system does not need the terminal inside an editor to call.
    let iterm = ("TERM_PROGRAM", "iTerm.app");
    let version = ("TERM_PROGRAM_VERSION", "470");
    for (inner, on_mac) in [
        ("TMUX", Way::Bell),
        ("STY", Way::Bell),
        ("NVIM", mac(false)),
        ("VIM_TERMINAL", mac(false)),
        ("INSIDE_EMACS", mac(false)),
    ] {
        let inner = (inner, "x");
        assert_eq!(way(&[iterm, inner]), Way::Bell, "{inner:?}");
        assert_eq!(way(&[apple, version, inner]), on_mac, "{inner:?}");
        let remote = ("SSH_TTY", "/dev/ttys001");
        assert_eq!(way(&[apple, version, inner, remote]), Way::Bell);
    }
    // Started from it, but not in it.
    let kitty = ("TERM", "xterm-kitty");
    assert_eq!(way(&[apple, version, kitty]), Way::System);
    // However the terminal around the editor is recognized.
    let editor = ("NVIM", "/tmp/nvim.sock");
    let remote = ("SSH_TTY", "/dev/pts/1");
    assert_eq!(way(&[kitty, editor]), Way::Bell);
    assert_eq!(way(&[("LC_TERMINAL", "iTerm2"), remote, editor]), Way::Bell);
    let iterm = ("LC_TERMINAL", "iTerm2");
    assert_eq!(way(&[iterm, ("SSH_TTY", "/dev/pts/1")]), Way::System);
    assert_eq!(way(&[iterm]), Way::Bell, "started from it, but not in it");
    assert_eq!(way(&[]), Way::Bell);
}

#[test]
fn the_text_names_the_directory_and_cannot_steer_the_terminal() {
    let told = |way, news, project: &str| {
        let mut out = Vec::new();
        let mut watch = Watch::new(way, Instant::now());
        watch.tell(news, project, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    };
    assert_eq!(
        told(Way::System, News::Asks, "/home/me/shop"),
        "\x1b]9;Lattice needs your answer — shop\x1b\\"
    );
    assert_eq!(
        told(Way::System, News::Failed, "/home/me/商店/"),
        "\x1b]9;Lattice stopped with an error — 商店\x1b\\"
    );
    assert_eq!(
        told(Way::System, News::Finished, "/"),
        "\x1b]9;Lattice finished\x1b\\"
    );
    let bad = told(Way::System, News::Finished, "/a\x1b]0;x\x07\u{9c}b\nc");
    let inner = &bad["\x1b]9;".len()..bad.len() - "\x1b\\".len()];
    assert!(!inner.contains(|c: char| c.is_control()), "{bad:?}");
    let turned = told(Way::System, News::Finished, "/a\u{202e}b");
    assert_eq!(turned, "\x1b]9;Lattice finished — a\\u{202e}b\x1b\\");
    assert_eq!(told(Way::Bell, News::Asks, "/home/me/shop"), "\x07");
    let long = told(Way::System, News::Finished, &"x".repeat(5_000));
    assert!(long.chars().count() < 120);
}

#[test]
fn it_is_on_until_turned_off_and_keeps_the_other_preferences() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("preferences.json");
    assert!(wanted(None) && wanted(Some(&path)), "no file yet");
    std::fs::write(&path, r#"{"model":"mine","statusBar":["model"]}"#).unwrap();
    assert!(wanted(Some(&path)), "a file from before");

    let answer = command("off", Some(&path));
    assert!(answer.contains("are off"), "{answer}");
    assert!(!wanted(Some(&path)));
    assert!(command("", Some(&path)).contains("are off"));
    let kept = lattice::preferences::load_from(&path);
    assert_eq!(kept["model"], "mine");
    assert_eq!(kept["statusBar"][0], "model");

    assert!(command("on", Some(&path)).contains("are on"));
    assert!(wanted(Some(&path)));
    assert!(command("maybe", Some(&path)).starts_with("usage"));
    std::fs::write(&path, "not json").unwrap();
    assert!(wanted(Some(&path)));
    assert!(command("off", Some(&path)).starts_with("Not saved"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "not json");
    assert!(command("off", None).contains("no home directory"));
}
