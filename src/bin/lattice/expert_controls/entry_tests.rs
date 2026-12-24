use super::*;
use ratatui::crossterm::event::KeyEvent;

#[test]
fn expert_completion_uses_exp_without_taking_the_existing_ex_exit_prefix() {
    for command in ["/exp", "/experts"] {
        let mut ui = Ui::replayed(&[]);
        ui.draft.edit().set(command);
        assert!(!on_key(
            &mut ui,
            None,
            KeyEvent::from(KeyCode::Enter),
            &Hit::default()
        ));
        assert_eq!(ui.panel.active(), Some(panels::AT_EXPERTS));
    }
}

#[test]
fn ctrl_u_clears_an_expert_field_and_no_other_letter_with_ctrl_is_typed() {
    let mut ui = Ui::replayed(&[]);
    run_slash(&mut ui, "/experts", None);
    let press = |ui: &mut Ui, code, modifiers| {
        assert!(!on_key(
            ui,
            None,
            KeyEvent::new(code, modifiers),
            &Hit::default()
        ));
    };
    press(&mut ui, KeyCode::Char('n'), KeyModifiers::NONE);
    let form = |ui: &Ui| match ui.experts.display().mode {
        lattice::view::expert_panel::Mode::Form { values, active, .. } => (values, active),
        _ => panic!("the form is closed"),
    };
    let mut texts = 0;
    for _ in 0..7 {
        let (before, at) = form(&ui);
        ui.experts.paste("ab");
        let text = form(&ui).0 != before;
        press(&mut ui, KeyCode::Left, KeyModifiers::NONE);
        let shown = form(&ui).0;
        for letter in ('a'..='z').chain([' ']).filter(|letter| *letter != 'u') {
            press(&mut ui, KeyCode::Char(letter), KeyModifiers::CONTROL);
        }
        assert_eq!(form(&ui).0, shown, "{at}");
        press(&mut ui, KeyCode::Char('u'), KeyModifiers::CONTROL);
        if text {
            texts += 1;
            assert_eq!(form(&ui).0[at], "");
            // The caret went along.
            press(&mut ui, KeyCode::Char('u'), KeyModifiers::NONE);
            assert_eq!(form(&ui).0[at], "u");
        } else {
            assert_eq!(form(&ui).0, shown, "{at}: chosen, not typed");
        }
        press(&mut ui, KeyCode::Tab, KeyModifiers::NONE);
    }
    assert_eq!(texts, 4);
    assert!(ui.draft.editor().text().is_empty());
}

#[test]
fn expert_panel_keyboard_and_multiline_render_preserve_the_conversation_draft() {
    let mut ui = Ui::replayed(&[]);
    ui.draft.edit().set("unsent conversation");
    run_slash(&mut ui, "/experts", None);
    assert_eq!(ui.panel.active(), Some(panels::AT_EXPERTS));
    assert!(!ui.busy());
    on_key(
        &mut ui,
        None,
        KeyEvent::from(KeyCode::Char('n')),
        &Hit::default(),
    );
    for _ in 0..5 {
        on_key(&mut ui, None, KeyEvent::from(KeyCode::Tab), &Hit::default());
    }
    ui.experts
        .paste("Check the boundary.\n保留第二行。\nDo not silently retry.");
    for width in [30, 60, 100] {
        let lines = panel_lines(panels::AT_EXPERTS, &ui, width);
        let text = lines
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("保留第二行。"));
        let keys = key_help::fit(panels::experts::keys(&ui), width - 2);
        assert!(keys.contains(&"F2 save".to_string()), "{keys:?}");
        for line in lines {
            assert!(lattice::wrap::str_cols(&line.to_string()) <= width);
        }
    }
    let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(100, 40)).unwrap();
    draw(&mut terminal, &ui).unwrap();
    let screen: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(screen.contains("Experts"));
    // TestBackend retains a padding cell after each double-width character.
    assert!(screen.replace(' ', "").contains("保留第二行。"), "{screen}");
    on_key(&mut ui, None, KeyEvent::from(KeyCode::Esc), &Hit::default());
    assert_eq!(ui.panel.active(), Some(panels::AT_EXPERTS));
    on_key(&mut ui, None, KeyEvent::from(KeyCode::Esc), &Hit::default());
    assert!(!ui.panel.is_visible());
    assert_eq!(ui.draft.editor().text(), "unsent conversation");
}
