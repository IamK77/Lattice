//! Which keys a card takes, and where the others go.
use crate::terminal_host::*;
use ratatui::crossterm::event::{KeyEvent, MouseEvent, MouseEventKind};
use view::AuthorizationChoice as Choice;

fn press(ui: &mut Ui, code: KeyCode) {
    with(ui, code, KeyModifiers::NONE);
}

fn with(ui: &mut Ui, code: KeyCode, modifiers: KeyModifiers) {
    let key = KeyEvent::new(code, modifiers);
    assert!(!on_key(ui, None, key, &Hit::default()));
}

fn type_text(ui: &mut Ui, text: &str) {
    for letter in text.chars() {
        press(ui, KeyCode::Char(letter));
    }
}

/// A question comes in, as it does while somebody does something else.
fn ask(ui: &mut Ui, id: &str) {
    ui.domain.authorizations.set_scoped(true);
    ui.note_authorization(&lattice::EventEnvelope {
        v: 1,
        id: id.into(),
        seq: 1,
        stream: "main".into(),
        time: "t".into(),
        event_type: lattice::components::operation_policy::AUTH_REQUESTED.into(),
        source: "operations".into(),
        causes: vec![format!("call-{id}")],
        origin: None,
        reason: None,
        payload: json!({"tool": "Run", "summary": "make", "grants": [{"kind": "fixture"}]}),
    });
}

fn selected(ui: &Ui) -> Choice {
    ui.authorization_prompt().unwrap().unwrap().selected
}

fn told(ui: &Ui) -> &str {
    ui.flash.as_deref().unwrap_or_default()
}

const TO_MESSAGE: &str = "What you type goes into your message. ↑↓ and Enter answer the request";
const TO_FORM: &str = "What you type goes on into the form. ↑↓ and Enter answer the request";
const NOWHERE: &str = "Nothing takes what you type now. ↑↓ and Enter answer the request";
const TOO_SOON: &str = "That key came too soon. Wait a second, then choose";
const TOO_LATE: &str = "The request has just gone. Wait a second, then press Enter";

#[test]
fn letters_and_their_corrections_go_into_the_message() {
    let mut ui = Ui::replayed(&[]);
    type_text(&mut ui, "please ");
    ask(&mut ui, "one");
    ui.domain.authorizations.settle();
    type_text(&mut ui, "fip");
    assert_eq!(told(&ui), TO_MESSAGE);
    press(&mut ui, KeyCode::Backspace);
    type_text(&mut ui, "x tihs");
    with(&mut ui, KeyCode::Char('w'), KeyModifiers::CONTROL);
    type_text(&mut ui, "it");
    with(&mut ui, KeyCode::Enter, KeyModifiers::SHIFT);
    type_text(&mut ui, "界");
    press(&mut ui, KeyCode::Home);
    type_text(&mut ui, "- ");
    assert_eq!(ui.input(), "please fix it\n- 界");
    assert_eq!(ui.pending_auth(), Some("one"));
    assert_eq!(selected(&ui), Choice::Refuse);
}

#[test]
fn enter_counts_a_second_after_the_last_letter() {
    let mut ui = Ui::replayed(&[]);
    ask(&mut ui, "one");
    ui.domain.authorizations.settle();
    type_text(&mut ui, "stop");
    press(&mut ui, KeyCode::Enter);
    assert_eq!(ui.pending_auth(), Some("one"));
    assert_eq!(told(&ui), TOO_SOON);
    ui.domain.authorizations.settle();
    press(&mut ui, KeyCode::Up);
    assert_eq!(selected(&ui), Choice::Flow);
    press(&mut ui, KeyCode::Enter);
    assert_eq!(ui.pending_auth(), None);
    assert_eq!(ui.input(), "stop", "and is not sent");
}

/// Somebody chooses, has a second thought, and writes that instead.
#[test]
fn typing_takes_the_choice_back() {
    let mut ui = Ui::replayed(&[]);
    ask(&mut ui, "one");
    for write in [
        |ui: &mut Ui| type_text(ui, "no"),
        |ui: &mut Ui| absorb_paste(ui, "no"),
        |ui: &mut Ui| press(ui, KeyCode::Left),
    ] {
        ui.domain.authorizations.settle();
        press(&mut ui, KeyCode::Up);
        assert_eq!(selected(&ui), Choice::Flow);
        write(&mut ui);
        assert_eq!(selected(&ui), Choice::Refuse);
    }
}

#[test]
fn an_arrow_in_the_first_second_chooses_nothing_and_begins_it_again() {
    let mut ui = Ui::replayed(&[]);
    ask(&mut ui, "one");
    for key in [KeyCode::Up, KeyCode::Down, KeyCode::Up, KeyCode::Enter] {
        press(&mut ui, key);
        assert_eq!(told(&ui), TOO_SOON);
        assert_eq!(selected(&ui), Choice::Refuse);
    }
    assert_eq!(ui.pending_auth(), Some("one"));
    ui.domain.authorizations.settle();
    press(&mut ui, KeyCode::Up);
    press(&mut ui, KeyCode::Up);
    assert_eq!(selected(&ui), Choice::Once);
}

#[test]
fn a_paste_with_line_breaks_is_no_answer() {
    let mut ui = Ui::replayed(&[]);
    ask(&mut ui, "one");
    ui.domain.authorizations.settle();
    let text = "if it fails,\nfix it\nplease\n";
    absorb_paste(&mut ui, text);
    assert_eq!(told(&ui), TO_MESSAGE);
    press(&mut ui, KeyCode::Enter);
    assert_eq!(ui.pending_auth(), Some("one"));
    assert_eq!(ui.input(), text);
    // A terminal without bracketed paste sends keys.
    ui.draft.edit().clear();
    ui.domain.authorizations.settle();
    for letter in text.chars() {
        match letter {
            '\n' => press(&mut ui, KeyCode::Enter),
            letter => press(&mut ui, KeyCode::Char(letter)),
        }
    }
    assert_eq!(ui.pending_auth(), Some("one"));
    assert_eq!(selected(&ui), Choice::Refuse);
    assert_eq!(ui.input(), text.replace('\n', ""));
}

#[test]
fn enter_for_one_card_is_not_for_the_next() {
    let mut ui = Ui::replayed(&[]);
    for id in ["one", "two", "three"] {
        ask(&mut ui, id);
    }
    ui.domain.authorizations.settle();
    press(&mut ui, KeyCode::Enter);
    assert_eq!(ui.pending_auth(), Some("two"));
    for _ in 0..3 {
        press(&mut ui, KeyCode::Enter);
    }
    assert_eq!(ui.pending_auth(), Some("two"));
    ui.domain.authorizations.settle();
    press(&mut ui, KeyCode::Up);
    press(&mut ui, KeyCode::Enter);
    assert_eq!(ui.pending_auth(), Some("three"));
    assert_eq!(selected(&ui), Choice::Refuse);
    // Refusing is always possible.
    press(&mut ui, KeyCode::Esc);
    assert_eq!(ui.pending_auth(), None);
}

/// Answered here or somewhere else, the card is gone, and Enter is on its way.
#[test]
fn enter_for_a_card_that_has_gone_is_not_for_what_it_hid() {
    let answer = |ui: &mut Ui| {
        ui.domain.authorizations.settle();
        press(ui, KeyCode::Enter);
    };
    let gone = |ui: &mut Ui| {
        ui.domain.authorizations.settle();
        ui.domain.authorizations.restore(Vec::new());
    };
    for close in [answer, gone] {
        let mut ui = Ui::replayed(&[]);
        ask(&mut ui, "one");
        type_text(&mut ui, "half a sent");
        close(&mut ui);
        assert_eq!(ui.pending_auth(), None);
        for _ in 0..3 {
            press(&mut ui, KeyCode::Enter);
            assert_eq!(told(&ui), TOO_LATE);
            assert_eq!(ui.input(), "half a sent");
        }
        with(&mut ui, KeyCode::Enter, KeyModifiers::SHIFT);
        assert_eq!(ui.input(), "half a sent\n", "writing goes on");
        ui.domain.authorizations.settle();
        press(&mut ui, KeyCode::Enter);
        assert_eq!(ui.input(), "", "sent");

        ui.panel.show(AT_MODELS);
        ui.controls.open_form();
        ask(&mut ui, "two");
        close(&mut ui);
        for modifiers in [KeyModifiers::NONE, KeyModifiers::SHIFT] {
            with(&mut ui, KeyCode::Enter, modifiers);
            assert_eq!(told(&ui), TOO_LATE);
        }
        assert!(ui.controls.form().unwrap().problem.is_none());
        ui.domain.authorizations.settle();
        press(&mut ui, KeyCode::Enter);
        assert!(ui.controls.form().unwrap().problem.is_some(), "submitted");
    }
}

/// Held down, or pressed again and again, they stay what they were.
#[test]
fn a_key_that_came_too_soon_begins_the_second_again() {
    let mut ui = Ui::replayed(&[]);
    let most = std::time::Duration::from_millis(900);
    ask(&mut ui, "one");
    for key in [KeyCode::Up, KeyCode::Enter, KeyCode::Enter] {
        ui.domain.authorizations.pass(most);
        press(&mut ui, key);
        assert_eq!(told(&ui), TOO_SOON);
    }
    ui.domain.authorizations.settle();
    type_text(&mut ui, "half a sent");
    ui.domain.authorizations.restore(Vec::new());
    for _ in 0..3 {
        ui.domain.authorizations.pass(most);
        press(&mut ui, KeyCode::Enter);
        assert_eq!(told(&ui), TOO_LATE);
    }
    assert_eq!(ui.input(), "half a sent");
}

/// Who waits a second for each card answers it at the first try.
#[test]
fn cards_in_a_row_are_answered_with_an_arrow_and_enter_each() {
    let mut ui = Ui::replayed(&[]);
    let mut shown = None;
    let cards = ["one", "two", "three"];
    for id in cards {
        ask(&mut ui, id);
    }
    for id in cards {
        ui.domain.authorizations.drawn(&mut shown);
        assert_eq!(ui.pending_auth(), Some(id));
        ui.domain.authorizations.settle();
        // Nothing of this is a key.
        ui.domain.authorizations.drawn(&mut shown);
        for kind in [MouseEventKind::Moved, MouseEventKind::ScrollUp] {
            let mouse = MouseEvent {
                kind,
                column: 3,
                row: 3,
                modifiers: KeyModifiers::NONE,
            };
            on_mouse(&mut ui, mouse, &Hit::default());
        }
        let area = ratatui::backend::TestBackend::new(60, 20);
        draw(&mut Terminal::new(area).unwrap(), &ui).unwrap();
        press(&mut ui, KeyCode::Up);
        assert_eq!(selected(&ui), Choice::Flow);
        press(&mut ui, KeyCode::Enter);
    }
    assert_eq!(ui.pending_auth(), None);
}

/// Somebody looks for an earlier message, to send it again.
#[test]
fn a_card_that_opens_between_the_arrows_and_enter_is_not_answered() {
    let mut ui = Ui::replayed(&[]);
    for message in ["first", "second"] {
        type_text(&mut ui, message);
        press(&mut ui, KeyCode::Enter);
    }
    press(&mut ui, KeyCode::Up);
    assert_eq!(ui.input(), "second");
    ask(&mut ui, "one");
    press(&mut ui, KeyCode::Up);
    press(&mut ui, KeyCode::Enter);
    assert_eq!(ui.pending_auth(), Some("one"));
    assert_eq!(selected(&ui), Choice::Refuse);
    assert_eq!(ui.input(), "second");
}

#[test]
fn a_form_gets_what_is_typed_and_the_message_does_not() {
    let mut ui = Ui::replayed(&[]);
    ui.panel.show(AT_MODELS);
    ui.controls.open_form();
    press(&mut ui, KeyCode::BackTab);
    type_text(&mut ui, "secret-");
    ask(&mut ui, "one");
    type_text(&mut ui, "part");
    assert_eq!(told(&ui), TO_FORM);
    press(&mut ui, KeyCode::Left);
    absorb_paste(&mut ui, "-end");
    let form = |ui: &Ui| {
        let form = ui.controls.form().unwrap();
        (form.at, form.values.to_vec())
    };
    assert_eq!(form(&ui).0, model_controls::KEY);
    assert_eq!(form(&ui).1[model_controls::KEY], "secret-part-end");
    press(&mut ui, KeyCode::Tab);
    assert_eq!(form(&ui).0, 0);
    type_text(&mut ui, "name");
    assert_eq!(form(&ui).1[0], "name");
    with(&mut ui, KeyCode::Char('u'), KeyModifiers::CONTROL);
    assert_eq!(form(&ui).1[0], "");
    press(&mut ui, KeyCode::BackTab);
    assert_eq!(form(&ui).0, model_controls::KEY);
    press(&mut ui, KeyCode::Enter);
    assert_eq!(ui.pending_auth(), Some("one"));
    assert!(ui.controls.form().is_some(), "not submitted either");
    // It is the field before for as long as the form is there.
    ui.domain.authorizations.settle();
    press(&mut ui, KeyCode::BackTab);
    assert_eq!(form(&ui).0, model_controls::KEY - 1);
    assert_ne!(told(&ui), "No live session", "not the permission");
    assert_eq!(ui.input(), "");
}

#[test]
fn the_form_of_an_expert_is_edited_as_without_the_card() {
    use lattice::view::expert_panel::Mode;
    let write = |ui: &mut Ui| {
        type_text(ui, "abd");
        press(ui, KeyCode::Left);
        type_text(ui, "c");
        press(ui, KeyCode::Home);
        press(ui, KeyCode::Delete);
        press(ui, KeyCode::BackTab);
        press(ui, KeyCode::Tab);
        for _ in 0..5 {
            press(ui, KeyCode::Tab);
        }
        type_text(ui, "one");
        with(ui, KeyCode::Enter, KeyModifiers::SHIFT);
        type_text(ui, "two");
    };
    let filled = |ui: &Ui| match ui.experts.display().mode {
        Mode::Form { values, active, .. } => (values.to_vec(), active),
        _ => panic!("the form is closed"),
    };
    let open = || {
        let mut ui = Ui::replayed(&[]);
        run_slash(&mut ui, "/experts", None);
        press(&mut ui, KeyCode::Char('n'));
        ui
    };
    let mut without = open();
    write(&mut without);
    let (values, _) = filled(&without);
    assert_eq!((&*values[1], &*values[6]), ("bcd", "one\ntwo"));
    let mut ui = open();
    ask(&mut ui, "one");
    write(&mut ui);
    assert_eq!(told(&ui), TO_FORM);
    assert_eq!(filled(&ui), filled(&without));
    assert_eq!(ui.pending_auth(), Some("one"));
    assert_eq!(ui.input(), "");
}

/// They are commands there, and the card hides what they would do.
#[test]
fn letters_for_a_list_do_nothing_while_a_card_hides_it() {
    let mut ui = Ui::replayed(&[]);
    ui.panel.show(AT_MODELS);
    ui.controls.ask_delete("model".into());
    ask(&mut ui, "one");
    press(&mut ui, KeyCode::BackTab);
    assert_eq!(told(&ui), TOO_SOON, "not the permission");
    for letter in ['y', 'a', 'd', 's'] {
        press(&mut ui, KeyCode::Char(letter));
        assert_eq!(told(&ui), NOWHERE);
    }
    absorb_paste(&mut ui, "yes");
    assert_eq!(told(&ui), NOWHERE);
    assert_eq!(ui.controls.deletion(), Some("model"));
    assert!(ui.controls.form().is_none());
    ui.domain.authorizations.settle();
    press(&mut ui, KeyCode::Char('y'));
    press(&mut ui, KeyCode::Enter);
    assert_eq!(ui.pending_auth(), Some("one"));
    assert_eq!(ui.input(), "");
    ui.domain.authorizations.settle();
    press(&mut ui, KeyCode::BackTab);
    assert_eq!(told(&ui), "No live session", "asks for the permission now");
    for open in [
        |ui: &mut Ui| ui.controls.open_dial(ui.domain.model.effort()),
        |ui: &mut Ui| ui.controls.seed_picker(0),
        |ui: &mut Ui| ui.panel.show(AT_COMMANDS),
    ] {
        let mut ui = Ui::replayed(&[]);
        open(&mut ui);
        ask(&mut ui, "one");
        type_text(&mut ui, "stop");
        assert_eq!(told(&ui), NOWHERE);
        assert_eq!(ui.input(), "");
    }
}

/// As the loop does it: a frame, then the keys.
#[test]
fn enter_right_after_the_first_frame_of_a_card_is_no_answer() {
    let mut shown = None;
    let mut here = Ui::replayed(&[]);
    here.domain.authorizations.drawn(&mut shown);
    // It has waited in another tab, or for a screen that hung.
    let mut there = Ui::replayed(&[]);
    ask(&mut there, "one");
    there.domain.authorizations.settle();
    there.domain.authorizations.drawn(&mut shown);
    press(&mut there, KeyCode::Up);
    press(&mut there, KeyCode::Enter);
    assert_eq!(there.pending_auth(), Some("one"));
    assert_eq!(selected(&there), Choice::Refuse);
    there.domain.authorizations.settle();
    there.domain.authorizations.drawn(&mut shown);
    press(&mut there, KeyCode::Enter);
    assert_eq!(there.pending_auth(), None);
}
