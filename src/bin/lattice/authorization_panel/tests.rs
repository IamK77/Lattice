use super::*;
use lattice::view::authorization_request;
use serde_json::json;

fn asking(script: &str, prefix: &[&str]) -> AuthorizationPrompt {
    AuthorizationPrompt {
        request: "ev_13_internal".into(),
        asks: authorization_request(
            &json!({
                "tool": "Run",
                "summary": format!("Execute this shell operation: {script}"),
                "grants": [{"kind": "command_prefix", "tool": "Run", "prefix": prefix}],
            }),
            &json!({}),
        ),
        choices: vec![Choice::Once, Choice::Flow, Choice::Refuse],
        selected: Choice::Refuse,
        detail_line: 0,
    }
}

fn rows(prompt: &AuthorizationPrompt, width: usize, height: usize) -> Vec<String> {
    lines(prompt, width, height)
        .iter()
        .map(ToString::to_string)
        .collect()
}

/// The card as it is drawn in a window of this size.
fn card(prompt: &AuthorizationPrompt, columns: usize, window: usize) -> Vec<String> {
    let height = height(prompt, columns, window);
    let rows = rows(prompt, columns, height);
    assert_eq!(rows.len(), height, "no row of the card is wasted");
    rows
}

#[test]
fn a_short_command_is_all_there_before_the_choices() {
    let prompt = asking("git push origin main", &["git", "push", "origin"]);
    let rows = card(&prompt, 98, 32);
    assert_eq!(rows[0], "Run this command?");
    assert_eq!(rows[1], "git push origin main");
    let choices = rows.iter().position(|row| row.is_empty()).unwrap() + 1;
    assert_eq!(
        rows[choices..],
        [
            "  Allow once",
            "  Allow for this conversation: git push origin …, with any further arguments",
            "> Refuse request",
        ]
    );
    let shown = rows.join("\n");
    assert!(!shown.contains("ev_13"), "no internal number: {shown}");
    assert!(!shown.contains("PgUp"), "nothing to page through: {shown}");
    // All of it fits the smallest usual window as well.
    let narrow = card(&prompt, 58, 24).join("\n");
    assert!(!narrow.contains("PgUp"), "{narrow}");
}

#[test]
fn the_card_grows_with_its_text_up_to_half_of_the_window() {
    let script: Vec<String> = (0..42).map(|n| format!("step-{n:02}")).collect();
    let long = asking(&script.join("\n"), &["bash"]);
    for (window, expected) in [(12, 10), (24, 10), (32, 14), (45, 20)] {
        assert_eq!(height(&long, 98, window), expected, "window of {window}");
    }
    let all = card(&long, 98, 200);
    assert!(all.contains(&"step-41".to_string()));
    assert!(!all.join("\n").contains("PgUp"));
    let short = asking("ls -l", &["ls", "-l"]);
    assert!(height(&short, 98, 24) <= LEAST);
}

#[test]
fn a_long_script_can_be_read_to_its_end_with_the_choices_in_sight() {
    let script: Vec<String> = (0..42)
        .map(|n| format!("step-{n:02} {}", "argument ".repeat(n % 7)))
        .collect();
    for (width, height) in [(24, 6), (24, 10), (58, 10), (98, 14)] {
        let mut prompt = asking(&script.join("\n"), &["bash"]);
        let mut seen = String::new();
        for _ in 0..400 {
            let rows = rows(&prompt, width, height);
            assert!(rows.len() <= height);
            assert!(rows.last().unwrap().starts_with("> Refuse"));
            assert!(rows.iter().any(|row| row.contains("Lines ")));
            seen.push_str(&rows.join("\n"));
            let next = scroll(&prompt, width, height, true);
            if next == prompt.detail_line {
                break;
            }
            prompt.detail_line = next;
        }
        for n in 0..42 {
            assert!(seen.contains(&format!("step-{n:02}")), "{width}: step {n}");
        }
        assert!(seen.contains("reopening"), "the notes too");
        let last = prompt.detail_line;
        prompt.detail_line = scroll(&prompt, width, height, false);
        assert!(prompt.detail_line < last);
        prompt.detail_line = usize::MAX;
        let end = rows(&prompt, width, height).join(" ");
        assert!(end.contains("does."), "{end}");
    }
}

#[test]
fn a_permission_too_long_for_its_row_is_written_out_above() {
    let words = [
        "cargo",
        "test",
        "--package",
        "a-long-package-name",
        "--release",
    ];
    let prompt = asking(&words.join(" "), &words);
    let covers = "cargo test --package a-long-package-name --release …, with any further arguments";
    let narrow = rows(&prompt, 58, 40);
    let choice = narrow
        .iter()
        .find(|row| row.starts_with("  Allow for this"))
        .unwrap();
    // Not a part of it, which could pass for the whole.
    assert_eq!(choice, "  Allow for this conversation: all listed above");
    let text = narrow.join(" ").replace("  ", " ");
    assert!(text.contains(covers), "{text}");
    // On a later page it is not above.
    let paged = rows(&prompt, 58, 7);
    assert!(!paged.join(" ").contains("any further"), "{paged:#?}");
    let choice = "  Allow for this conversation: PgDn shows what it covers";
    assert!(paged.contains(&choice.to_string()), "{paged:#?}");
    let wide = rows(&prompt, 200, 40).join("\n");
    assert_eq!(wide.matches(covers).count(), 1, "said once: {wide}");
    assert!(!wide.contains("listed above"));
}

#[test]
fn small_panels_keep_the_selected_choice_and_never_emit_terminal_controls() {
    let mut prompt = asking("ls \u{1b}[2J\tmore\ndetails", &["ls", "\u{1b}[2J"]);
    for selected in prompt.choices.clone() {
        prompt.selected = selected;
        for height in 1..14 {
            let rows = rows(&prompt, 24, height);
            assert!(rows.len() <= height);
            assert!(rows.iter().any(|row| row.starts_with("> ")), "{rows:?}");
            let text = rows.join("");
            assert!(!text.contains(|c: char| c.is_control()), "{text:?}");
        }
    }
    let wide = rows(&prompt, 100, 20).join("\n");
    assert!(!wide.contains("Trust permanently"));
}
