//! Transient authorization choices and scrollable details, never transcript text.
use std::cell::RefCell;
use std::rc::Rc;

use super::text::clip;
use super::theme::{ACCENT, DIM, FG, WARM};
use lattice::view::{AuthorizationChoice as Choice, AuthorizationPrompt, AuthorizationRequest};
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
    whole(prompt, detail_rows(prompt, width).len()).min(most)
}

/// The title, so many rows of details, a blank row and the choices.
fn whole(prompt: &AuthorizationPrompt, details: usize) -> usize {
    details + prompt.choices.len() + 2
}

/// What a choice says in its one row. A permission that does not fit is not
/// shown in part, which could be read as all of it; the text above has it.
fn label(prompt: &AuthorizationPrompt, choice: Choice, width: usize, paged: bool) -> String {
    match choice {
        Choice::Once if !prompt.asks.yes.is_empty() => prompt.asks.yes.clone(),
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

type Rows = Vec<(String, Color)>;

/// What was laid out last, and for what.
struct LaidOut {
    asks: AuthorizationRequest,
    has_flow: bool,
    width: usize,
    rows: Rc<Rows>,
}

thread_local! {
    /// The card is drawn many times a second while it waits, and what is in a
    /// skill can be long.
    static LAID_OUT: RefCell<Option<LaidOut>> = const { RefCell::new(None) };
}

fn detail_rows(prompt: &AuthorizationPrompt, width: usize) -> Rc<Rows> {
    let has_flow = prompt.choices.contains(&Choice::Flow);
    LAID_OUT.with_borrow_mut(|last| {
        let same = last.as_ref().filter(|last| {
            (last.width, last.has_flow) == (width, has_flow) && last.asks == prompt.asks
        });
        if let Some(same) = same {
            return Rc::clone(&same.rows);
        }
        let rows = Rc::new(lay_out(prompt, width));
        *last = Some(LaidOut {
            asks: prompt.asks.clone(),
            has_flow,
            width,
            rows: Rc::clone(&rows),
        });
        rows
    })
}

fn lay_out(prompt: &AuthorizationPrompt, width: usize) -> Rows {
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
    let mut rows = Vec::new();
    for (text, color) in &parts {
        broken(text, "", *color, width, &mut rows);
    }
    for (at, passage) in asks.passages.iter().enumerate() {
        if at > 0 {
            rows.push((String::new(), DIM));
        }
        broken(&passage.about, "", FG, width, &mut rows);
        broken(&passage.text, BAR, FG, width, &mut rows);
    }
    rows
}

/// Before each row of a text that is not ours. The rows are broken here, so
/// none is without it.
const BAR: &str = "│ ";

fn broken(text: &str, before: &str, color: Color, width: usize, rows: &mut Rows) {
    let room = width.saturating_sub(wrap::str_cols(before)).max(1);
    for line in text.lines() {
        for runs in wrap::wrap(&[Run::new(line, 0)], room) {
            let row = runs.into_iter().map(|run| run.text);
            rows.push((before.chars().map(String::from).chain(row).collect(), color));
        }
    }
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
    let details = detail_rows(prompt, width).len();
    if whole(prompt, details) <= height {
        return 0;
    }
    let room = detail_room(prompt, height).max(1);
    let maximum = details.saturating_sub(room);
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
    let details = detail_rows(prompt, width);
    let complete = whole(prompt, details.len()) <= height;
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
