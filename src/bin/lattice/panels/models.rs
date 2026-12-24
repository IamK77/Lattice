//! Model catalog presentation. The caller supplies the catalog path; this
//! module never reads the environment, writes a model or commits a selection.

use super::{key_column, table_row, thousands};
use crate::terminal_host::model_controls::{FORMAT, KEY, KEY_VARIABLE};
use crate::terminal_host::text;
use lattice::models::catalog::api_name;
use lattice::view::{ModelForm, View};

pub(crate) fn rows(view: &dyn View, width: usize, catalog_path: &str) -> Vec<(String, String)> {
    let models = view.models();
    if let Some(form) = view.model_form() {
        let mut rows = vec![(
            String::new(),
            "  a model to add to ~/.lattice/models.json".to_string(),
        )];
        let not_offered = if form.names_variable {
            KEY
        } else {
            KEY_VARIABLE
        };
        for (i, (label, hint)) in ModelForm::FIELDS.iter().enumerate() {
            if i == not_offered {
                continue;
            }
            let mark = if i == form.at { "▸" } else { " " };
            let value = &form.values[i];
            let shown = match i {
                FORMAT => api_name(value).to_string(),
                // The direct key must not be readable in a screenshot.
                KEY => "•".repeat(value.chars().count().min(24)),
                _ => value.clone(),
            };
            let trailing = if i == form.at && i != FORMAT { "_" } else { "" };
            let after = if value.is_empty() && i != form.at {
                format!("  {hint}")
            } else {
                String::new()
            };
            rows.push((
                // Room for the longest label, which comes and goes with a switch.
                format!("{mark} {label:<12}"),
                format!("  {shown}{trailing}{after}"),
            ));
        }
        rows.push((String::new(), String::new()));
        // Beside the column of labels, which is as wide as in the rows above.
        let room = width.saturating_sub(4 + 2 + 16);
        let whole = |text: &str| {
            let lines = text::rows(text, room, 6).into_iter();
            lines.map(|line| (String::new(), format!("  {line}")))
        };
        if let Some(problem) = &form.problem {
            rows.extend(whole(problem));
            rows.push((String::new(), String::new()));
        }
        // The other keys are in the status bar.
        let arrows = match form.at {
            FORMAT => "← → choose the format",
            KEY => "← → name a variable instead, which empties this field",
            KEY_VARIABLE => "← → enter the key instead, which empties this field",
            _ => return rows,
        };
        rows.extend(whole(arrows));
        return rows;
    }
    if models.rows.is_empty() {
        return vec![
            (
                "catalog".to_string(),
                "no models configured — a to add one".to_string(),
            ),
            (String::new(), format!("  {catalog_path}")),
        ];
    }
    let sel = view.panel_sel().min(models.rows.len() - 1);
    let keys: Vec<String> = models
        .rows
        .iter()
        .map(|row| format!("▸ {}", row.id))
        .collect();
    let col = key_column(keys.iter().map(String::as_str));
    let room = width.saturating_sub(col + 4 + 2);
    const COLS: [usize; 3] = [22, 12, 0];
    let states: Vec<&str> = models
        .rows
        .iter()
        .enumerate()
        .map(|(i, row)| state(Some(i) == models.now, row.key_present))
        .collect();
    let widest = states.iter().map(|text| text.len()).max().unwrap_or(0);
    let lay = |state: &str, a: &str, b: &str, c: &str| {
        let cells = [
            (state, widest + 2),
            (a, COLS[0]),
            (b, COLS[1]),
            (c, COLS[2]),
        ];
        // Nothing special about any of them: no column for it.
        let cells = &cells[usize::from(widest == 0)..];
        format!("  {}", table_row(cells, room))
    };
    let mut rows = vec![(String::new(), lay("", "model", "API", "endpoint"))];
    for (i, row) in models.rows.iter().enumerate() {
        let mark = if i == sel { "▸" } else { " " };
        rows.push((
            format!("{mark} {}", row.id),
            lay(states[i], &row.model, &row.dialect, &row.endpoint),
        ));
        if i == sel && view.panel_open() {
            let say = |k: &str, v: String| (String::new(), format!("    {k:<16}{v}"));
            rows.push(say(
                "context window",
                match row.window {
                    Some(w) => format!("{} tokens", thousands(w)),
                    None => "not declared".to_string(),
                },
            ));
            rows.push(say(
                "reads images",
                if row.accepts_images { "yes" } else { "no" }.to_string(),
            ));
            rows.push(say(
                "thinking",
                if row.rungs.is_empty() {
                    "no levels to choose".to_string()
                } else {
                    row.rungs.join(" · ")
                },
            ));
            rows.push(say("api key", super::key_state(row)));
        }
    }
    rows.push((String::new(), String::new()));
    if let Some(id) = view.confirm_delete() {
        rows.push((String::new(), format!("  delete {id} from the catalog?")));
        rows.push((
            String::new(),
            "  gone for good — a key written in it goes too".to_string(),
        ));
    }
    rows
}

pub(crate) fn keys(view: &dyn View) -> &'static [&'static str] {
    if view.model_form().is_some() {
        &["↑↓/Tab field", "Enter add", "Ctrl-U clear", "Esc cancel"]
    } else if view.confirm_delete().is_some() {
        &["y delete", "any other key keeps it"]
    } else if view.models().rows.is_empty() {
        &["a add", "← → tabs", "Esc close"]
    } else {
        &[
            "↑↓ choose",
            "s switch",
            "a add",
            "d delete",
            "Enter info",
            "← → tabs",
            "Esc close",
        ]
    }
}

/// What is special about a model, in words. Empty for most of them.
fn state(current: bool, key_present: bool) -> &'static str {
    match (current, key_present) {
        (true, true) => "current",
        (true, false) => "current, no key",
        (false, false) => "no key",
        (false, true) => "",
    }
}
