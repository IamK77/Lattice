use super::super::i18n::{self, Language};
use super::*;

fn press(line: &mut Line, code: KeyCode, modifiers: KeyModifiers) -> Press {
    line.press(KeyEvent::new(code, modifiers), 5)
}
fn plain(line: &mut Line, code: KeyCode) -> Press {
    press(line, code, KeyModifiers::NONE)
}
fn ctrl(line: &mut Line, c: char) -> Press {
    press(line, KeyCode::Char(c), KeyModifiers::CONTROL)
}
fn typed(line: &mut Line, text: &str) {
    for c in text.chars() {
        assert_eq!(plain(line, KeyCode::Char(c)), Press::Stay);
    }
}
fn shown(line: &Line, columns: usize) -> Vec<String> {
    let (rows, _) = line.rows("Question", "Enter: continue", columns, 5);
    rows.into_iter()
        .map(|row| row.into_iter().map(|(_, text)| text).collect())
        .collect()
}

#[test]
fn ctrl_u_clears_text_and_secrets_wherever_the_caret_is() {
    for mut line in [Line::text("https://wrong.invalid", vec![]), Line::secret()] {
        typed(&mut line, "abc");
        plain(&mut line, KeyCode::Left);
        assert_eq!(ctrl(&mut line, 'u'), Press::Stay);
        assert_eq!(line.answer(), "");
        typed(&mut line, "u");
        assert_eq!(line.answer(), "u");
    }
}

#[test]
fn only_characters_are_typed_and_only_presses_count() {
    let mut line = Line::text("", vec![]);
    ctrl(&mut line, 'x');
    assert_eq!(line.answer(), "");
    let alt_gr = KeyModifiers::CONTROL | KeyModifiers::ALT;
    press(&mut line, KeyCode::Char('@'), alt_gr);
    assert_eq!(line.answer(), "@");
    for code in [KeyCode::Char('x'), KeyCode::Enter, KeyCode::Esc] {
        let release = KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Release);
        assert_eq!(line.press(release, 5), Press::Stay);
    }
    assert_eq!(line.answer(), "@");
    assert_eq!(plain(&mut line, KeyCode::Enter), Press::Submit);
    assert_eq!(ctrl(&mut line, 'j'), Press::Submit);
    for c in ['d', 'g'] {
        assert_eq!(ctrl(&mut line, c), Press::Back);
    }
    assert_eq!(plain(&mut line, KeyCode::Esc), Press::Back);
    assert_eq!(ctrl(&mut line, 'c'), Press::Cancel);
}

#[test]
fn a_secret_is_never_shown_typed_pasted_or_refused() {
    let mut line = Line::secret();
    assert_eq!(line.options(), 0);
    // Characters that are nowhere else on the page.
    let secret = "ZW界\u{301}X9";
    for step in 0..4 {
        match step {
            0 => typed(&mut line, "Z"),
            1 => assert!(line.paste("W界\u{301}X9\r\n")),
            2 => {
                for _ in 0..5 {
                    plain(&mut line, KeyCode::Left);
                }
                plain(&mut line, KeyCode::Tab);
                plain(&mut line, KeyCode::Down);
            }
            _ => {
                assert!(!line.paste(&format!("{secret}\n{secret}")));
                line.refuse(i18n::text(Language::English, i18n::Id::PasteSingle, &[]));
            }
        }
        let page = shown(&line, 60).join("\n");
        assert!(!page.contains(|c| secret.contains(c)), "step {step}");
        assert!(page.contains(if step == 0 { "? Question *" } else { "******" }));
    }
    assert_eq!(line.answer(), "ZW界\u{301}X9");
    let (_, caret) = line.rows("Question", "", 60, 5);
    assert_eq!(caret, (2, "? Question *".len()), "below two rows of error");
}

/// An address copied together with its key would show the key.
#[test]
fn a_paste_of_several_values_is_refused_as_a_whole() {
    for mut line in [Line::text("", vec![]), Line::secret()] {
        typed(&mut line, "ab");
        plain(&mut line, KeyCode::Left);
        for several in [
            "x\ny",
            "x\r\ny\r\n",
            "x\ry",
            "x\ty",
            "\nx\n\ny",
            "\u{1b}[31mx",
        ] {
            assert!(!line.paste(several), "{several:?}");
            assert_eq!(line.answer(), "ab");
        }
        line.refuse("Not usable".into());
        assert!(line.paste("\r\nx y\r\n"));
        assert_eq!(line.answer(), "ax yb");
        assert!(!shown(&line, 60).contains(&"# Not usable".into()));
    }
}

#[test]
fn suggestions_follow_the_text_and_are_taken_whole() {
    let models = ["text-one", "vision-one", "vision-two", "vision-three"];
    let mut line = Line::text("", models.map(str::to_owned).to_vec());
    assert_eq!(shown(&line, 60).len(), 6);
    typed(&mut line, "VIS");
    assert_eq!(line.answer(), "VIS", "nothing is highlighted by itself");
    plain(&mut line, KeyCode::Down);
    plain(&mut line, KeyCode::Down);
    assert_eq!(line.answer(), "vision-two");
    assert!(shown(&line, 60).contains(&"> vision-two".into()));
    plain(&mut line, KeyCode::PageDown);
    assert_eq!(line.answer(), "vision-three");
    plain(&mut line, KeyCode::PageUp);
    assert_eq!(line.answer(), "VIS");
    plain(&mut line, KeyCode::Down);
    plain(&mut line, KeyCode::Tab);
    assert_eq!(shown(&line, 60)[0], "? Question vision-one");
    typed(&mut line, "x");
    assert_eq!(line.answer(), "vision-onex");
    plain(&mut line, KeyCode::Down);
    assert_eq!(line.answer(), "vision-onex");

    // A long list scrolls with the highlight and says where it goes on.
    let many = (0..9).map(|i| format!("model-{i}")).collect();
    let mut line = Line::text("", many);
    for _ in 0..5 {
        plain(&mut line, KeyCode::Down);
    }
    assert_eq!(
        shown(&line, 60)[1..6],
        [
            "^ model-2",
            "  model-3",
            "> model-4",
            "  model-5",
            "v model-6"
        ]
    );
}

#[test]
fn a_long_value_wraps_and_the_caret_follows_it() {
    let value = "x".repeat(30);
    let mut line = Line::text(&value, vec![]);
    line.refuse("Not usable".into());
    assert_eq!(
        shown(&line, 41),
        [
            "# Not usable".into(),
            format!("? Question {}", "x".repeat(29)),
            "x".into(),
            "[Enter: continue]".to_owned(),
        ]
    );
    let caret = |line: &Line| line.rows("Question", "", 41, 5).1;
    assert_eq!(caret(&line), (2, 1));
    plain(&mut line, KeyCode::Home);
    assert_eq!(caret(&line), (1, 11));
    press(&mut line, KeyCode::Delete, KeyModifiers::CONTROL);
    assert_eq!(line.answer(), "");
}
