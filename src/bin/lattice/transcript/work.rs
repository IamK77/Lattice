//! Work-run identity, folding threshold, and summary. No UI mutation or reads.
use crate::terminal_host::theme::{DIM, ERR, FG, WARM};
use lattice::view::{Entry, ToolCard, ToolStatus};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

pub(super) const FOLD_FROM: usize = 2;
const FOLD_CHANGED: usize = 3;

pub(super) fn entry_key(e: &Entry) -> Option<String> {
    match e {
        Entry::Tool(c) => c.call.clone(),
        Entry::Thinking(c) => Some(c.call.clone()),
        _ => None,
    }
}

pub(super) fn work_group(entries: &[Entry], from: usize) -> usize {
    let mut end = from;
    while end < entries.len() && matches!(entries[end], Entry::Tool(_) | Entry::Thinking(_)) {
        end += 1;
    }
    end
}

pub(super) fn tool_count(group: &[Entry]) -> usize {
    group.iter().filter(|e| matches!(e, Entry::Tool(_))).count()
}

/// The same identity is used for rendering and for keyboard folding.
pub(crate) fn group_key(group: &[Entry]) -> Option<String> {
    group.iter().find_map(entry_key)
}

pub(crate) fn folded_work(group: &[Entry], folded: bool) -> Line<'static> {
    let dim = Style::default().fg(DIM);
    let cards: Vec<&ToolCard> = group
        .iter()
        .filter_map(|e| match e {
            Entry::Tool(card) => Some(card),
            _ => None,
        })
        .collect();
    let steps = cards.len();
    let mut changed: Vec<&str> = cards
        .iter()
        .filter(|c| c.status != ToolStatus::Failed)
        .filter_map(|c| c.changed.as_deref())
        .collect();
    // Preserve adjacent-only deduplication and the existing unknown-change text.
    changed.dedup();
    let failed = cards
        .iter()
        .filter(|c| c.status == ToolStatus::Failed)
        .count();
    let plural = if steps == 1 { "step" } else { "steps" };
    // Only a call with a result can say so. One that was cut off, or goes on,
    // may have changed something without a word. So may an expert that was left
    // to work: its call is over, and it is not.
    let over =
        |c: &&ToolCard| matches!(c.status, ToolStatus::Ok | ToolStatus::Failed) && !c.is_sent_off();
    let tail = match changed.len() {
        0 if cards.iter().all(over) => " and changed nothing".to_string(),
        0 => String::new(),
        n if n <= FOLD_CHANGED => format!(" and changed {}", join_and(&changed)),
        n => format!(" and changed {n} files"),
    };
    let mut spans = vec![
        Span::styled(if folded { "" } else { "▾ " }.to_string(), dim),
        Span::styled(
            format!("ran {steps} {plural}{tail}"),
            if changed.is_empty() {
                dim.add_modifier(Modifier::ITALIC)
            } else {
                Style::default().fg(FG).add_modifier(Modifier::ITALIC)
            },
        ),
    ];
    if failed > 0 {
        spans.push(Span::styled(
            format!(" · {failed} failed"),
            Style::default().fg(ERR),
        ));
    }
    let with = |status| cards.iter().filter(|c| c.status == status).count();
    for (count, label) in [
        (with(ToolStatus::Cancelled), "stopped"),
        (with(ToolStatus::Background), "running in background"),
        (
            cards.iter().filter(|c| c.is_sent_off()).count(),
            "sent to background",
        ),
        (with(ToolStatus::Unknown), "outcome unknown"),
    ] {
        if count > 0 {
            spans.push(Span::styled(
                format!(" · {count} {label}"),
                Style::default().fg(WARM),
            ));
        }
    }
    spans.push(Span::styled(
        if folded {
            "  (Ctrl-O)"
        } else {
            "  (Ctrl-O to fold)"
        }
        .to_string(),
        dim,
    ));
    Line::from(spans)
}

fn join_and(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [only] => only.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(call: Option<&str>, status: ToolStatus, changed: Option<&str>) -> Entry {
        Entry::Tool(ToolCard {
            call: call.map(str::to_string),
            name: "tool".into(),
            args: serde_json::json!({}),
            status,
            output: vec![],
            changed: changed.map(str::to_string),
            edit_diff: None,
        })
    }

    #[test]
    fn work_identity_is_the_first_available_key_and_stops_at_a_reply() {
        let entries = vec![
            card(None, ToolStatus::Ok, None),
            Entry::Thinking(lattice::view::ThinkingCard {
                call: "thought".into(),
                lines: vec![],
            }),
            card(Some("tool"), ToolStatus::Ok, None),
            Entry::Agent("reply".into()),
        ];
        assert_eq!(work_group(&entries, 0), 3);
        assert_eq!(work_group(&entries, 3), 3);
        assert_eq!(tool_count(&entries[..3]), 2);
        assert_eq!(group_key(&entries[..3]).as_deref(), Some("thought"));
        assert_eq!(group_key(&entries[..1]), None);
    }

    #[test]
    fn summary_preserves_failed_background_and_unknown_outcomes() {
        let group = vec![
            card(Some("a"), ToolStatus::Failed, Some("not-written")),
            card(Some("b"), ToolStatus::Background, None),
            card(Some("c"), ToolStatus::Unknown, None),
        ];
        let folded = folded_work(&group, true).to_string();
        assert!(folded.contains("ran 3 steps · "), "{folded}");
        assert!(!folded.contains("not-written"));
        assert!(folded.contains("1 failed"));
        assert!(folded.contains("1 running in background"));
        assert!(folded.contains("1 outcome unknown"));
        assert!(folded.ends_with("(Ctrl-O)"));
        assert!(folded_work(&group, false)
            .to_string()
            .ends_with("(Ctrl-O to fold)"));
    }

    #[test]
    fn only_calls_with_a_result_are_said_to_have_changed_nothing() {
        let said = |cards: &[Entry]| folded_work(cards, true).to_string();
        let done = || card(Some("a"), ToolStatus::Ok, None);
        let failed = card(Some("b"), ToolStatus::Failed, None);
        assert!(said(&[done(), failed]).starts_with("ran 2 steps and changed nothing"));
        for (status, label) in [
            (ToolStatus::Cancelled, " · 1 stopped"),
            (ToolStatus::Unknown, " · 1 outcome unknown"),
            (ToolStatus::Background, " · 1 running in background"),
            (ToolStatus::Running, ""),
        ] {
            let folded = said(&[done(), card(Some("b"), status, None)]);
            assert_eq!(folded, format!("ran 2 steps{label}  (Ctrl-O)"));
            let written = card(Some("c"), ToolStatus::Ok, Some("a.rs"));
            let folded = said(&[written, card(Some("b"), status, None)]);
            let expected = format!("ran 2 steps and changed a.rs{label}  (Ctrl-O)");
            assert_eq!(folded, expected);
        }
        // No card is ever told that such an expert is done.
        let mut expert = card(Some("b"), ToolStatus::Ok, None);
        if let Entry::Tool(card) = &mut expert {
            card.name = "AskExpert".into();
            card.output = vec!["Moved to the background".into()];
        }
        let folded = said(&[done(), expert]);
        assert_eq!(folded, "ran 2 steps · 1 sent to background  (Ctrl-O)");
    }
}
