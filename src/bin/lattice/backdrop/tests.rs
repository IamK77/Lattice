use super::*;
use crate::terminal_host::*;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyEvent, MouseEvent, MouseEventKind};

const WHITE: &str = "\x1b]11;rgb:ffff/ffff/ffff\x07";

/// What crossterm makes of bytes that arrive together.
fn typed(bytes: &str) -> Vec<Event> {
    let mut events = Vec::new();
    let mut bytes = bytes.chars();
    while let Some(c) = bytes.next() {
        let (c, alt) = match (c, bytes.clone().next()) {
            ('\x1b', None) => ('\x1b', KeyModifiers::NONE),
            // The second Esc ends the first one and is gone.
            ('\x1b', Some(next)) => {
                bytes.next();
                let alt = next != '\x1b';
                let held = if alt {
                    KeyModifiers::ALT
                } else {
                    KeyModifiers::NONE
                };
                (next, held)
            }
            _ => (c, KeyModifiers::NONE),
        };
        let (code, held) = match c {
            '\x1b' => (KeyCode::Esc, KeyModifiers::NONE),
            '\r' => (KeyCode::Enter, KeyModifiers::NONE),
            '\x07' => (KeyCode::Char('g'), KeyModifiers::CONTROL),
            c if c.is_uppercase() => (KeyCode::Char(c), KeyModifiers::SHIFT),
            c => (KeyCode::Char(c), KeyModifiers::NONE),
        };
        events.push(Event::Key(KeyEvent::new(code, held | alt)));
    }
    events
}

/// Events in order; `None` is a pause longer than anybody waits for the next.
struct Script(VecDeque<Option<Event>>);

impl Source for Script {
    fn poll(&mut self, _: Duration) -> io::Result<bool> {
        if self.0.front().is_some_and(Option::is_some) {
            return Ok(true);
        }
        self.0.pop_front();
        Ok(false)
    }
    fn read(&mut self) -> io::Result<Event> {
        Ok(self.0.pop_front().flatten().expect("read after a poll"))
    }
}

/// Bytes that arrive in parts, with a pause after each.
fn script(parts: &[&str]) -> Script {
    let events = parts.iter().flat_map(|part| {
        let part = typed(part).into_iter().map(Some);
        part.chain(std::iter::once(None))
    });
    Script(events.collect())
}

/// Everything that is handed out, and whether the terminal said it is light.
fn heard(script: Script) -> (Vec<Event>, Option<bool>) {
    let mut input = Input::new(script, true);
    let mut events = Vec::new();
    loop {
        match input.next(Duration::ZERO).unwrap() {
            Some(event) => events.push(event),
            None if input.source.0.is_empty() => break,
            None => {}
        }
    }
    let answered = input.awaited.is_none().then_some(input.light);
    (events, answered)
}

fn heard_from(parts: &[&str]) -> (Vec<Event>, Option<bool>) {
    heard(script(parts))
}

#[test]
fn an_answer_is_read_in_all_its_forms() {
    for (answer, light) in [
        ("\x1b]11;rgb:ffff/ffff/ffff\x07", true),
        ("\x1b]11;rgb:FFFF/FFFF/DDDD\x1b\\", true),
        ("\x1b]11;rgb:f/f/f\x07", true),
        ("\x1b]11;rgb:fd/f6/e3\x1b\\", true),
        ("\x1b]11;rgb:fff/fff/fff\x07", true),
        ("\x1b]11;rgba:ffff/ffff/ffff/0000\x07", true),
        ("\x1b]11;rgb:0000/0000/0000\x07", false),
        ("\x1b]11;rgb:1e1e/1e1e/1e1e\x1b\\", false),
        ("\x1b]11;rgb:0/0/0\x07", false),
        ("\x1b]11;rgba:0000/2b2b/3636/ffff\x1b\\", false),
        // Without an end, or with half of one.
        ("\x1b]11;rgb:ffff/ffff/ffff", true),
        ("\x1b]11;rgb:ffff/ffff/ffff\x1b", true),
    ] {
        assert_eq!(heard_from(&[answer]), (vec![], Some(light)), "{answer:?}");
    }
}

#[test]
fn a_wrong_answer_counts_as_dark_and_is_not_typed_either() {
    for answer in [
        "\x1b]11;\x07",
        "\x1b]11;?\x07",
        "\x1b]11;white\x07",
        "\x1b]11;rgb:\x07",
        "\x1b]11;rgb:ffff/ffff\x07",
        "\x1b]11;rgb:ffff/ffff/ffff/ffff\x07",
        "\x1b]11;rgba:ffff/ffff/ffff\x1b\\",
        "\x1b]11;rgb:fffff/fffff/fffff\x07",
        "\x1b]11;rgb:+fff/+fff/+fff\x07",
        "\x1b]11;rgb:ffff//ffff\x07",
        "\x1b]11;rgb:gggg/ffff/ffff\x07",
        "\x1b]11;cmyk:ffff/ffff/ffff\x07",
    ] {
        assert_eq!(heard_from(&[answer]), (vec![], Some(false)), "{answer:?}");
    }
}

#[test]
fn light_is_what_black_reads_better_on_than_white() {
    let light = |r, g, b| is_light([r, g, b].map(|part: u8| f64::from(part) / 255.0));
    // A plain average has pure blue and pure green the same.
    assert!(!light(0, 0, 255));
    assert!(light(0, 255, 0));
    assert!(!light(117, 117, 117));
    assert!(light(118, 118, 118));
}

#[test]
fn keys_around_the_answer_stay_in_order() {
    for (parts, keys) in [
        (vec!["be", WHITE, "fore\r"], "before\r"),
        (vec![&*format!("be{WHITE}fore\r")], "before\r"),
        // Two Esc in a row reach the program as one, and a bare `]` after it.
        (vec![&*format!("\x1b{WHITE}x")], "\x1b"),
        // Nothing separates a pressed Alt+] from the answer.
        (vec![&*format!("a\x1b]{WHITE}b")], "a\x1b]b"),
        (vec![&*format!("\x1b]11{WHITE}b")], "\x1b]11b"),
        // The end of the answer is missing.
        (vec!["\x1b]11;rgb:ffff/ffff/ffff\r"], "\r"),
    ] {
        let expected = match keys {
            "\x1b" => [typed("\x1b"), typed("x")].concat(),
            keys => typed(keys),
        };
        assert_eq!(heard_from(&parts), (expected, Some(true)), "{parts:?}");
    }
}

#[test]
fn an_answer_that_trickles_in_is_still_one() {
    let bytes: Vec<String> = WHITE.chars().map(String::from).collect();
    // A pause that is too short to be one: the parts of a slow serial line.
    let slow = bytes.iter().flat_map(|byte| typed(byte)).map(Some);
    let (events, light) = heard(Script(slow.collect()));
    assert_eq!((events, light), (typed("\x1b"), Some(true)));

    let end = ["\x1b", "]11;rgb:ffff/ffff/ffff", "\x1b", "\\", "x"];
    let slow = end.iter().flat_map(|part| typed(part)).map(Some);
    let (events, light) = heard(Script(slow.collect()));
    let expected = [typed("\x1b"), typed("x")].concat();
    assert_eq!((events, light), (expected, Some(true)));
}

/// Events that come some time after one another, in milliseconds.
struct Line(VecDeque<(u64, Event)>);

impl Source for Line {
    fn poll(&mut self, timeout: Duration) -> io::Result<bool> {
        let Some((wait, _)) = self.0.front_mut() else {
            return Ok(false);
        };
        let left = wait.saturating_sub(timeout.as_millis() as u64);
        let arrived = left == 0;
        *wait = left;
        Ok(arrived)
    }
    fn read(&mut self) -> io::Result<Event> {
        Ok(self.0.pop_front().unwrap().1)
    }
}

#[test]
fn an_answer_cut_in_two_is_not_typed() {
    let answer = typed(WHITE);
    for (at, pause) in [(1, 100), (2, 200), (6, 400), (12, 900)] {
        let events = answer.iter().cloned().enumerate();
        let events = events.map(|(n, event)| (if n == at { pause } else { 0 }, event));
        let mut input = Input::new(Line(events.collect()), true);
        for _ in 0..100 {
            let typed = input.next(Duration::from_millis(50)).unwrap();
            assert_eq!(typed, None, "cut at {at} for {pause} ms");
        }
        assert!(input.light, "cut at {at} for {pause} ms");
    }
}

#[test]
fn a_resize_or_the_mouse_does_not_break_the_answer() {
    let others = [
        Event::Resize(80, 24),
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column: 1,
            row: 1,
            modifiers: KeyModifiers::NONE,
        }),
    ];
    for other in others {
        for at in 1..typed(WHITE).len() {
            let mut events = typed(WHITE);
            events.insert(at, other.clone());
            let script = Script(events.into_iter().map(Some).collect());
            assert_eq!(heard(script), (vec![other.clone()], Some(true)), "{at}");
        }
    }
}

#[test]
fn a_mouse_that_keeps_moving_does_not_hold_back_what_is_typed() {
    let moved = Event::Mouse(MouseEvent {
        kind: MouseEventKind::Moved,
        column: 1,
        row: 1,
        modifiers: KeyModifiers::NONE,
    });
    let mut events = typed("\x1b]");
    events.extend(vec![moved; 40]);
    let key = events[0].clone();
    let script = Script(events.into_iter().map(Some).collect());
    let mut input = Input::new(script, true);
    assert_eq!(input.next(Duration::from_millis(50)).unwrap(), Some(key));
    assert!(input.source.0.len() >= 30, "{}", input.source.0.len());
}

#[test]
fn what_a_person_types_is_never_taken_for_an_answer() {
    for keys in [
        "\x1b]",
        "\x1b]x",
        "\x1b]1",
        "\x1b]11",
        "\x1b]12;rgb:ffff/ffff/ffff\x07",
        "\x1b]\x1b]\x1b]",
        "]11;rgb:ffff/ffff/ffff\x07",
        "[11;rgb:ffff/ffff/ffff",
        "a]11;",
        "\x07\x1b\\",
    ] {
        assert_eq!(heard_from(&[keys]), (typed(keys), None), "{keys:?}");
    }
    // With time between the keys, not even the whole opening is one.
    let slow = ["\x1b]", "1", "1", ";", "\x1b", "]", "1"];
    let expected: Vec<_> = slow.iter().flat_map(|part| typed(part)).collect();
    assert_eq!(heard_from(&slow), (expected, None));

    let paste = Event::Paste("\x1b]11;rgb:ffff/ffff/ffff\x07".into());
    let mut events = typed("\x1b]");
    events.push(paste);
    let script = Script(events.iter().cloned().map(Some).collect());
    assert_eq!(heard(script), (events, None));
}

#[test]
fn only_the_first_answer_to_a_question_is_taken_out() {
    let twice = format!("{WHITE}\x1b]11;rgb:0/0/0\x07");
    let (events, light) = heard_from(&[&twice]);
    assert_eq!(events, typed("\x1b]11;rgb:0/0/0\x07"));
    assert_eq!(light, Some(true));

    let mut input = Input::new(script(&[WHITE]), false);
    for key in typed(WHITE) {
        assert_eq!(input.next(Duration::ZERO).unwrap(), Some(key));
    }
    assert!(!input.backdrop(&mut Vec::new()).unwrap());
}

#[test]
fn the_first_frame_knows_what_has_arrived_by_then() {
    let mut input = Input::new(script(&[&format!("a{WHITE}b"), "c"]), true);
    input.settle().unwrap();
    let mut terminal = Vec::new();
    assert!(input.backdrop(&mut terminal).unwrap());
    assert!(input.backdrop(&mut terminal).unwrap());
    assert_eq!(terminal, b"\x1b]12;#cbcfd8\x1b\\", "the cursor is set once");
    let mut keys = Vec::new();
    while let Some(event) = input.next(Duration::ZERO).unwrap() {
        keys.push(event);
    }
    assert_eq!(keys, typed("ab"));

    // No answer yet: nothing is waited for and nothing is lost.
    let mut input = Input::new(script(&["a", WHITE]), true);
    input.settle().unwrap();
    assert!(!input.backdrop(&mut Vec::new()).unwrap());
    assert_eq!(
        input.next(Duration::ZERO).unwrap(),
        Some(typed("a").remove(0))
    );
    assert_eq!(input.next(Duration::ZERO).unwrap(), None);
    assert!(input.backdrop(&mut Vec::new()).unwrap());
}

#[test]
fn the_shell_gets_its_terminal_back_without_the_answer() {
    // Straight after the start the answer is waited for.
    let mut input = Input::new(script(&[WHITE]), true);
    let mut terminal = Vec::new();
    input.part(&mut terminal).unwrap();
    assert!(input.source.0.iter().all(Option::is_none));
    assert_eq!(terminal, b"", "a cursor that was not set is not reset");

    // Later nothing is, and what is typed for the shell stays unread.
    let mut input = Input::new(script(&["ls\r"]), true);
    input.asked = Instant::now() - Input::<Script>::PARTING;
    input.part(&mut terminal).unwrap();
    assert_eq!(input.source.0.len(), 4);
    assert_eq!(terminal, b"");

    let mut input = Input::new(script(&[WHITE]), true);
    input.settle().unwrap();
    input.backdrop(&mut Vec::new()).unwrap();
    input.part(&mut terminal).unwrap();
    assert_eq!(terminal, RESET_CURSOR.as_bytes());
}

/// The frame as the terminal has it. The second half of a wide character is
/// never sent: the first one covers it.
fn cells(term: &Terminal<TestBackend>) -> Vec<&ratatui::buffer::Cell> {
    let frame = term.backend().buffer();
    let mut cells = Vec::new();
    for y in 0..frame.area.height {
        let mut x = 0;
        while x < frame.area.width {
            let cell = &frame[(x, y)];
            cells.push(cell);
            x += (UnicodeWidthStr::width(cell.symbol()) as u16).max(1);
        }
    }
    cells
}

/// Screens with every kind of background the interface draws itself.
fn screens() -> Vec<Ui> {
    let talk = || {
        let mut ui = Ui::replayed(&[]);
        ui.push_local_card(Entry::User("问题 with `code`".into()));
        ui.push_local_card(Entry::Agent(
            "中文 and `code`, a [link](https://example.com)\n\n```rust\nfn main() {} // 注释\n```\n\n| a | b |\n|---|---|\n| 1 | 二 |".into(),
        ));
        ui
    };
    let mut all = vec![Ui::replayed(&[]), talk()];
    for target in [AT_COMMANDS, AT_CONTEXT, AT_MODELS, AT_USAGE, AT_CONFIG] {
        let mut ui = talk();
        ui.panel.show(target);
        all.push(ui);
    }
    let mut typing = talk();
    typing.interface_permission = true;
    typing.draft.edit().insert_str("/m");
    all.push(typing);
    all
}

#[test]
fn a_light_terminal_shows_through_nowhere_and_a_dark_one_as_before() {
    test_support::isolated(|| {
        for (n, mut ui) in screens().into_iter().enumerate() {
            for (w, h) in [(100, 30), (41, 12), (12, 5), (3, 2)] {
                let mut dark = Terminal::new(TestBackend::new(w, h)).unwrap();
                draw_ui(&mut dark, &mut ui).unwrap();
                let mut light = Terminal::new(TestBackend::new(w, h)).unwrap();
                draw_ui_on(&mut light, &mut ui, true).unwrap();
                let (dark, light) = (cells(&dark), cells(&light));
                assert_eq!(dark.len(), light.len());
                assert!(dark.iter().all(|cell| cell.bg != BACKDROP), "screen {n}");
                for (dark, light) in dark.into_iter().zip(light) {
                    let mut expected = dark.clone();
                    if expected.bg == Color::Reset {
                        expected.bg = BACKDROP;
                    }
                    match expected.fg {
                        Color::Reset => expected.fg = FG,
                        Color::Red => expected.fg = ERR,
                        _ => {}
                    }
                    assert_eq!(light, &expected, "screen {n} at {w}x{h}");
                }
            }
        }
    });
}

#[test]
fn a_late_answer_repaints_the_whole_frame() {
    test_support::isolated(|| {
        for mut ui in screens() {
            let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
            draw_ui(&mut term, &mut ui).unwrap();
            assert!(cells(&term).iter().any(|cell| cell.bg == Color::Reset));
            for size in [(80, 24), (100, 30), (60, 20)] {
                term.backend_mut().resize(size.0, size.1);
                draw_ui_on(&mut term, &mut ui, true).unwrap();
                for cell in cells(&term) {
                    assert_ne!(cell.bg, Color::Reset);
                    assert!(!matches!(cell.fg, Color::Reset | Color::Red));
                }
            }
        }
    });
}
