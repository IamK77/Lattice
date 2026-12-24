//! A window of 60 columns or less: nothing that matters is cut, and what is cut
//! says so.
use super::*;
use crate::terminal_host::tests::ui;
use lattice::components::operation_policy;
use lattice::view::{ModelRow, ModelView};
use ratatui::crossterm::event::KeyEvent;

fn press(ui: &mut Ui, code: KeyCode) {
    on_key(ui, None, KeyEvent::from(code), &Hit::default());
}

fn bar(ui: &Ui, width: u16) -> String {
    let rows = snapshot(ui, width, 24).rows;
    rows.last().unwrap().trim().to_string()
}

fn model(id: &str, key_present: bool) -> ModelRow {
    ModelRow {
        id: id.into(),
        model: format!("{id}-long-name"),
        dialect: "openai".into(),
        endpoint: "example.test".into(),
        key_env: "SOME_KEY".into(),
        key_present,
        ..ModelRow::default()
    }
}

fn with_models() -> Ui {
    let mut ui = ui(vec![Entry::Agent("an answer".into())], false);
    *ui.domain.model.fixture_catalog() = ModelView {
        rows: vec![model("here", true), model("other", false)],
        now: Some(0),
    };
    ui
}

fn asking() -> Ui {
    let mut asking = with_models();
    asking.note_authorization(&lattice::EventEnvelope {
        v: 1,
        id: "ev_1".into(),
        seq: 1,
        stream: "test".into(),
        time: "t".into(),
        event_type: operation_policy::AUTH_REQUESTED.into(),
        source: "gate".into(),
        causes: vec![],
        origin: None,
        reason: None,
        payload: json!({"held": "call", "tool": "Run", "summary": "ls", "grants": []}),
    });
    asking
}

/// Every state in which the bottom line explains keys, and the ones that have
/// to be there at any width.
fn modes() -> Vec<(&'static str, Ui, &'static [&'static str])> {
    let mut modes: Vec<(&str, Ui, &[&str])> = Vec::new();
    for (name, at) in [
        ("components", AT_COMPONENTS),
        ("grants", panels::AT_GRANTS),
        ("undo", panels::AT_UNDO),
        ("models", AT_MODELS),
        ("experts", panels::AT_EXPERTS),
        ("config", AT_CONFIG),
        ("commands", AT_COMMANDS),
    ] {
        let mut ui = with_models();
        ui.panel.show(at);
        modes.push((name, ui, &["Esc close"]));
    }
    modes.push(("permission", asking(), &["Enter confirm", "Esc refuse"]));
    let mut listing = with_models();
    listing.draft.edit().set("/");
    modes.push(("command list", listing, &["Enter run", "Esc cancel"]));
    let mut picking = with_models();
    picking.controls.seed_picker(0);
    modes.push(("model picker", picking, &["Enter switch", "Esc cancel"]));
    let mut form = with_models();
    form.panel.show(AT_MODELS);
    form.controls.open_form();
    modes.push(("model form", form, &["Enter add", "Esc cancel"]));
    modes
}

#[test]
fn the_keys_that_confirm_and_leave_are_whole_at_every_width() {
    for (name, ui, always) in modes() {
        for width in [40, 60, 100] {
            let bar = bar(&ui, width);
            for key in always {
                assert!(bar.contains(key), "{name} at {width}: {bar}");
            }
            assert!(!bar.contains('…'), "{name} at {width}: {bar}");
            // No key is there by half.
            let all = self::bar(&ui, 200);
            for key in bar.split(" · ") {
                let known = all.split(" · ").any(|whole| whole.trim() == key.trim());
                assert!(known, "{name} at {width}: {key:?} of {all}");
            }
        }
    }
}

#[test]
fn the_form_for_a_model_says_all_that_is_wrong() {
    let mut ui = with_models();
    ui.panel.show(AT_MODELS);
    ui.controls.open_form();
    let problem = "a key is missing: enter the key itself, or the name of a variable holding it";
    ui.controls.form_problem(problem.into());
    for width in [40, 60, 100] {
        let rows = snapshot(&ui, width, 30).rows.join(" ");
        let words: Vec<&str> = rows.split_whitespace().collect();
        assert!(words.join(" ").contains(problem), "{width}: {rows}");
    }
}

#[test]
fn the_form_says_that_the_other_kind_of_key_empties_the_field() {
    let mut ui = with_models();
    ui.panel.show(AT_MODELS);
    ui.controls.open_form();
    for _ in 0..4 {
        press(&mut ui, KeyCode::Tab);
    }
    for hint in [
        "← → name a variable instead, which empties this field",
        "← → enter the key instead, which empties this field",
    ] {
        for width in [40, 60, 100] {
            let rows = snapshot(&ui, width, 30).rows.join(" ");
            let words: Vec<&str> = rows.split_whitespace().collect();
            assert!(words.join(" ").contains(hint), "{width}: {rows}");
        }
        press(&mut ui, KeyCode::Right);
    }
}

/// Nothing else on the screen names these.
#[test]
fn a_usual_narrow_window_names_every_key_of_the_model_list() {
    let mut ui = with_models();
    ui.panel.show(AT_MODELS);
    let bar = bar(&ui, 60);
    for key in ["s switch", "a add", "d delete", "Enter info", "Esc close"] {
        assert!(bar.contains(key), "{bar}");
    }
}

#[test]
fn keys_are_explained_in_one_place() {
    for (name, ui, _) in modes() {
        let rows = snapshot(&ui, 100, 40).rows;
        let screen = rows.join("\n");
        let (above, bar) = rows.split_at(rows.len() - 1);
        for key in bar[0].trim().split(" · ") {
            // The page that lists all keys lists these too.
            if name != "commands" && key.starts_with(['E', 's', 'd', 'a', 'u', '↑']) {
                assert!(
                    !above.iter().any(|row| row.contains(key.trim())),
                    "{name}: {key} is there twice\n{screen}"
                );
            }
        }
    }
}

#[test]
fn a_notice_goes_on_in_the_next_row_and_says_when_it_is_cut() {
    let text = "here is the model this conversation is using — switch away first";
    let mut ui = with_models();
    ack(&mut ui, text);
    for width in [40, 60, 100] {
        let screen = snapshot(&ui, width, 24).rows;
        let joined: String = screen.join(" ");
        let words: Vec<&str> = joined.split_whitespace().collect();
        assert!(
            words.join(" ").contains(text),
            "{width}: {}",
            screen.join("\n")
        );
    }
    ack(&mut ui, "a long story ".repeat(60));
    let screen = snapshot(&ui, 40, 24).rows;
    let story: Vec<&String> = screen.iter().filter(|row| row.contains("story")).collect();
    assert_eq!(story.len(), 6, "{}", screen.join("\n"));
    assert!(story[5].trim_end().ends_with('…'), "{:?}", story[5]);
    // It does not push the input away in a very low window.
    let low = snapshot(&ui, 40, 9).rows;
    assert!(low.iter().any(|row| row.contains('❯')), "{low:#?}");
}

/// What was said before can be read again; what is asked now cannot wait.
#[test]
fn nothing_takes_room_from_a_permission_request() {
    let tab = |name: &str, current| lattice::view::Tab {
        name: name.into(),
        state: lattice::view::TabState::Idle,
        current,
    };
    let mut plain = asking();
    plain.tabs = vec![tab("1:main", true), tab("2:btw", false)];
    let mut noticed = asking();
    noticed.tabs = plain.tabs.clone();
    ack(
        &mut noticed,
        "a notice of some length, for more than one row",
    );
    let mut queued = asking();
    queued.tabs = plain.tabs.clone();
    let lines = ["said first", "said second", "said third"];
    queued.domain.unseen.restore(lines.map(String::from).into());
    let parts = [
        "Run this command?",
        "Allow once",
        "Allow for this",
        "Refuse request",
    ];
    let prompt = plain.authorization_prompt().unwrap().unwrap();
    for width in [24, 40, 60, 100] {
        for height in 5..24 {
            let shown = |ui: &Ui| {
                let screen = snapshot(ui, width, height).rows.join("\n");
                parts.map(|part| screen.contains(part))
            };
            assert_eq!(shown(&noticed), shown(&plain), "{width}x{height}");
            assert_eq!(shown(&queued), shown(&plain), "{width}x{height}");
            // The notice may say that the answer did not get through, so it
            // comes before the conversation: the row of conversations, the
            // card and its rules, the keys, and a blank row leave room for it.
            let (columns, window) = (width as usize - 2, height as usize);
            let card = authorization_panel::height(&prompt, columns, window);
            let screen = snapshot(&noticed, width, height).rows.join("\n");
            let room = window > 1 + card + 2 + 1 + 1;
            assert_eq!(screen.contains("a notice"), room, "{width}x{height}");
        }
    }
    let screen = snapshot(&noticed, 100, 24).rows.join("\n");
    assert!(screen.contains("a notice of some length"), "{screen}");
    let screen = snapshot(&queued, 100, 24).rows.join("\n");
    assert!(lines.iter().all(|line| screen.contains(line)), "{screen}");
}

#[test]
fn escape_closes_the_list_of_commands_and_keeps_what_is_typed() {
    let mut ui = with_models();
    ui.draft.edit().set("/mod");
    assert!(bar(&ui, 100).contains("Esc cancel"));
    press(&mut ui, KeyCode::Esc);
    assert_eq!(ui.input(), "/mod");
    let screen = snapshot(&ui, 100, 24).rows.join("\n");
    assert!(!screen.contains("▸ /model"), "{screen}");
    assert!(!screen.contains("Esc cancel"), "{screen}");

    // The arrows are the editor's again, and Enter sends what is there.
    press(&mut ui, KeyCode::Down);
    assert_eq!(ui.input(), "/mod");
    press(&mut ui, KeyCode::Enter);
    assert!(
        ui.flash
            .as_deref()
            .is_some_and(|text| text.contains("/mod")),
        "{:?}",
        ui.flash
    );

    // Going on typing opens it again, also when the same text comes back.
    ui.draft.edit().set("/mod");
    press(&mut ui, KeyCode::Esc);
    press(&mut ui, KeyCode::Char('e'));
    assert!(bar(&ui, 100).contains("Esc cancel"));
    press(&mut ui, KeyCode::Backspace);
    assert_eq!(ui.input(), "/mod");
    assert!(bar(&ui, 100).contains("Esc cancel"));
}

#[test]
fn a_model_without_a_key_says_so_in_its_row() {
    let mut ui = with_models();
    ui.panel.show(AT_MODELS);
    let rows = snapshot(&ui, 84, 26).rows;
    let row = |id: &str| rows.iter().find(|row| row.contains(id)).unwrap();
    assert!(row("here-long").contains("current"), "{rows:#?}");
    assert!(row("other-long").contains("no key"), "{rows:#?}");
    let screen = rows.join("\n");
    assert!(!screen.contains("• current ·"), "no legend: {screen}");

    // With nothing to say about any of them, no room is taken for it.
    ui.domain.model.fixture_catalog().rows[1].key_present = true;
    ui.domain.model.fixture_catalog().now = None;
    let rows = snapshot(&ui, 84, 26).rows;
    let row = rows.iter().find(|row| row.contains("here-long")).unwrap();
    assert!(!row.contains("current"));
    let gap = row.find("here-long").unwrap() - row.find("here").unwrap();
    assert!(gap <= 12, "{row}");
}
