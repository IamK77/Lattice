//! Transient authorization choices and scrollable details, never transcript text.
use super::text::clip;
use super::theme::{ACCENT, DIM, FG, WARM};
use lattice::view::{AuthorizationChoice as Choice, AuthorizationPrompt};
use lattice::wrap::{self, Run};
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

/// The card may always take this many rows, and half of a larger window.
const LEAST: usize = 10;
/// Paging is explained where the text is cut.
pub(super) const KEYS: &[&str] = &["↑↓ choose", "Enter confirm", "Esc refuse"];
/// The rules above and below the card.
const BORDERS: usize = 2;

/// As many rows as the card has text for, within its share of the window.
pub(super) fn height(prompt: &AuthorizationPrompt, width: usize, window: usize) -> usize {
    let most = (window / 2).saturating_sub(BORDERS).max(LEAST);
    whole(prompt, width).min(most)
}

/// The title, the details, a blank row and the choices.
fn whole(prompt: &AuthorizationPrompt, width: usize) -> usize {
    detail_rows(prompt, width).len() + prompt.choices.len() + 2
}

/// What a choice says in its one row. A permission that does not fit is not
/// shown in part, which could be read as all of it; the text above has it.
fn label(prompt: &AuthorizationPrompt, choice: Choice, width: usize, paged: bool) -> String {
    match choice {
        Choice::Once => "Allow once".into(),
        Choice::Flow if prompt.asks.covers.is_empty() => "Allow for this conversation".into(),
        Choice::Flow if covers_fit(prompt, width) => {
            format!("{CONVERSATION}: {}", prompt.asks.covers)
        }
        // What is above may be the first page only.
        Choice::Flow if paged => format!("{CONVERSATION}: PgDn shows what it covers"),
        Choice::Flow => format!("{CONVERSATION}: all listed above"),
        Choice::Permanent => "Trust permanently (across conversations)".into(),
        Choice::Refuse => "Refuse request".into(),
    }
}

const CONVERSATION: &str = "Allow for this conversation";

fn covers_fit(prompt: &AuthorizationPrompt, width: usize) -> bool {
    let whole = format!("{CONVERSATION}: {}", prompt.asks.covers);
    wrap::str_cols(&whole) <= label_room(width)
}

/// The columns a choice has, beside its marker.
fn label_room(width: usize) -> usize {
    width.saturating_sub(2)
}

fn detail_rows(prompt: &AuthorizationPrompt, width: usize) -> Vec<(String, Color)> {
    let asks = &prompt.asks;
    let mut parts = vec![(asks.subject.clone(), FG)];
    parts.extend(asks.notes.iter().map(|note| (note.clone(), DIM)));
    if prompt.choices.contains(&Choice::Flow) {
        if !covers_fit(prompt, width) {
            parts.push((format!("For this conversation: {}", asks.covers), FG));
        }
        let beyond = match asks.beyond.as_str() {
            "" => String::new(),
            beyond => format!(", {beyond}"),
        };
        // The notice that confirms it names /grants.
        let kept = format!("For this conversation: also after reopening{beyond}.");
        parts.push((kept, DIM));
    }
    parts
        .iter()
        .flat_map(|(text, color)| text.lines().map(move |line| (line, *color)))
        .flat_map(|(line, color)| {
            wrap::wrap(&[Run::new(line, 0)], width.max(1))
                .into_iter()
                .map(move |runs| (runs.into_iter().map(|run| run.text).collect(), color))
        })
        .collect()
}

/// Rows for details when they do not all fit: the title, where one is in the
/// text, and the choices take the rest.
fn detail_room(prompt: &AuthorizationPrompt, height: usize) -> usize {
    height.saturating_sub(prompt.choices.len() + 2)
}

pub(super) fn scroll(
    prompt: &AuthorizationPrompt,
    width: usize,
    height: usize,
    down: bool,
) -> usize {
    if whole(prompt, width) <= height {
        return 0;
    }
    let room = detail_room(prompt, height).max(1);
    let maximum = detail_rows(prompt, width).len().saturating_sub(room);
    let current = prompt.detail_line.min(maximum);
    if down {
        current.saturating_add(room).min(maximum)
    } else {
        current.saturating_sub(room)
    }
}

pub(super) fn lines(
    prompt: &AuthorizationPrompt,
    width: usize,
    height: usize,
) -> Vec<Line<'static>> {
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let complete = whole(prompt, width) <= height;
    let option = |choice: Choice| {
        let selected = prompt.selected == choice;
        let label = clip(&label(prompt, choice, width, !complete), label_room(width));
        Line::from(Span::styled(
            format!("{} {label}", if selected { ">" } else { " " }),
            if selected {
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(DIM)
            },
        ))
    };
    // A tiny panel follows the selected choice rather than hiding it below
    // the viewport. Growing the terminal restores all choices and details.
    if height <= prompt.choices.len() {
        let at = prompt
            .choices
            .iter()
            .position(|c| *c == prompt.selected)
            .unwrap_or(0);
        let start = at.saturating_sub(height - 1);
        return prompt
            .choices
            .iter()
            .skip(start)
            .take(height)
            .copied()
            .map(option)
            .collect();
    }
    let mut rows = Vec::new();
    if height > prompt.choices.len() + 1 {
        rows.push(Line::from(Span::styled(
            clip(&prompt.asks.title, width),
            Style::default().fg(WARM).add_modifier(Modifier::BOLD),
        )));
    }
    let details = detail_rows(prompt, width);
    let room = if complete {
        details.len()
    } else {
        detail_room(prompt, height)
    };
    let start = prompt
        .detail_line
        .min(details.len().saturating_sub(room.max(1)));
    let end = (start + room).min(details.len());
    rows.extend(
        details[start..end].iter().map(|(text, color)| {
            Line::from(Span::styled(text.clone(), Style::default().fg(*color)))
        }),
    );
    let between = if complete {
        String::new()
    } else if room == 0 {
        clip("Enlarge the window to see the request", width)
    } else {
        format!("Lines {}-{end} of {} · PgUp/PgDn", start + 1, details.len())
    };
    rows.push(Line::from(Span::styled(between, Style::default().fg(DIM))));
    rows.extend(prompt.choices.iter().copied().map(option));
    rows
}

#[cfg(test)]
#[path = "authorization_panel/tests.rs"]
mod tests;
