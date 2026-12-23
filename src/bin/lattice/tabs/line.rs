//! The row that names the open conversations. It is one row at any width, so
//! what matters most stays: which one this is, and whether any needs an answer.
use crate::terminal_host::theme::{ACCENT, DIM, WARM};
use lattice::view::{Tab, TabState};
use lattice::wrap::str_cols;
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

const GAP: &str = "  ";
const HIDDEN: &str = "…";

pub(crate) fn line(tabs: &[Tab], width: usize) -> Line<'static> {
    let all = 0..tabs.len();
    if columns(tabs, &all, true) <= width {
        return Line::from(spans(tabs, &all, true));
    }
    // Which ones ask may be out of sight, so say how many do.
    let asking = tabs
        .iter()
        .filter(|tab| tab.state == TabState::Approval)
        .count();
    let asking = match asking {
        0 => String::new(),
        n => format!("{GAP}!{n} approval"),
    };
    let room = width.saturating_sub(str_cols(&asking));
    let at = tabs.iter().position(|tab| tab.current).unwrap_or(0);
    // The state of this conversation is on the screen below; the others' is
    // not, so it goes only when nothing else can.
    let mut shown = at..at + 1;
    let state = columns(tabs, &shown, true) <= room;
    loop {
        let after = shown.start..(shown.end + 1).min(tabs.len());
        let before = shown.start.saturating_sub(1)..shown.end;
        let wider = [after, before]
            .into_iter()
            .find(|next| *next != shown && columns(tabs, next, state) <= room);
        match wider {
            Some(next) => shown = next,
            None => break,
        }
    }
    let mut spans = if columns(tabs, &shown, state) <= room {
        spans(tabs, &shown, state)
    } else {
        spans(&tabs[at..at + 1], &(0..1), false)
    };
    spans.push(Span::styled(asking, Style::default().fg(WARM)));
    Line::from(spans)
}

fn columns(tabs: &[Tab], shown: &std::ops::Range<usize>, state: bool) -> usize {
    spans(tabs, shown, state)
        .iter()
        .map(|span| str_cols(&span.content))
        .sum()
}

fn spans(tabs: &[Tab], shown: &std::ops::Range<usize>, state: bool) -> Vec<Span<'static>> {
    let dim = Style::default().fg(DIM);
    let mut spans = Vec::new();
    if shown.start > 0 {
        spans.push(Span::styled(format!("{HIDDEN}{GAP}"), dim));
    }
    for (at, tab) in tabs[shown.clone()].iter().enumerate() {
        if at > 0 {
            spans.push(Span::raw(GAP));
        }
        let name = if tab.current {
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
        } else {
            dim
        };
        spans.push(Span::styled(tab.name.clone(), name));
        if state && tab.state != TabState::Idle {
            let style = match tab.state {
                TabState::Approval => Style::default().fg(WARM),
                _ => dim,
            };
            spans.push(Span::styled(format!(" {}", tab.state.label()), style));
        }
    }
    if shown.end < tabs.len() {
        spans.push(Span::styled(format!("{GAP}{HIDDEN}"), dim));
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(name: &str, state: TabState, current: bool) -> Tab {
        Tab {
            name: name.into(),
            state,
            current,
        }
    }

    fn many(asking: usize, current: usize) -> Vec<Tab> {
        (1..=12)
            .map(|n| {
                let state = match n {
                    n if n <= asking => TabState::Approval,
                    _ => TabState::Working,
                };
                tab(&format!("{n}:btw {}", n - 1), state, n == current)
            })
            .collect()
    }

    #[test]
    fn it_lists_the_conversations_and_only_the_current_one_is_bold() {
        let tabs = [
            tab("1:main", TabState::Idle, true),
            tab("2:btw 1", TabState::Working, false),
            tab("3:btw 2", TabState::Approval, false),
        ];
        let line = line(&tabs, 80);
        assert_eq!(
            line.to_string(),
            "1:main  2:btw 1 working  3:btw 2 !approval"
        );
        let bold: Vec<&str> = line
            .spans
            .iter()
            .filter(|span| span.style.add_modifier.contains(Modifier::BOLD))
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(bold, ["1:main"]);
        assert!(line
            .spans
            .iter()
            .any(|span| span.content == " !approval" && span.style.fg == Some(WARM)));
    }

    #[test]
    fn a_narrow_row_keeps_the_current_one_and_the_number_that_ask() {
        assert_eq!(line(&many(3, 12), 24).to_string(), "12:btw 11  !3 approval");
        for current in 1..=12 {
            for width in 24..200 {
                let shown = line(&many(3, current), width).to_string();
                assert!(str_cols(&shown) <= width, "{width}: {shown}");
                assert!(
                    shown.contains(&format!("{current}:btw {}", current - 1)),
                    "{width}: {shown}"
                );
                let all = (1..=3).all(|n| shown.contains(&format!("{n}:btw {} !", n - 1)));
                assert!(all || shown.contains("!3 approval"), "{width}: {shown}");
                if width >= 40 {
                    let complete = shown.matches(":btw").count() == 12;
                    assert_eq!(complete, !shown.contains(HIDDEN), "{width}: {shown}");
                }
            }
        }
    }
}
