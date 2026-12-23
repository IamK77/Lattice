//! Context occupancy and growth presentation from measured view facts.
//! Tokens come from the provider; attribution uses byte shares, not a tokenizer.

use super::{thousands, thousands_wide};
use crate::terminal_host::material::accumulates;
use crate::terminal_host::text::ELLIPSIS;
use crate::terminal_host::theme::{
    ACCENT, ATMO, DIM, FG, LAND_DK, LAND_LT, LAND_MD, OCEAN_LT, OCEAN_MD, WARM,
};
use lattice::view::View;
use lattice::wrap;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

#[cfg(test)]
#[path = "context/tests.rs"]
mod tests;

pub(crate) fn rows(view: &dyn View) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    if let Some(failure) = view.compaction_status().and_then(|s| s.failure.as_ref()) {
        rows.push((
            "compact error".to_string(),
            format!("{} · {}", failure.code, failure.event),
        ));
        rows.push((String::new(), String::new()));
    }
    let window = view.models().current().and_then(|m| m.window);
    let Some(report) = view.usage() else {
        // No measurement is not a measurement of zero.
        rows.push((
            "so far".to_string(),
            "nothing sent yet — the reading appears after the first reply".to_string(),
        ));
        if let Some(w) = window {
            rows.push(("window".to_string(), format!("{} tokens", thousands(w))));
        }
        return rows;
    };
    // With a window, the share of it is said above the picture.
    if window.is_none_or(|w| w == 0) {
        rows.push((
            "prompt".to_string(),
            format!(
                "{} tokens (this model declares no window)",
                thousands(report.call.prompt)
            ),
        ));
    }
    rows.push((String::new(), String::new()));
    rows.push((
        "cache hits".to_string(),
        "  last call        this turn        session".to_string(),
    ));
    let rate = |u: &lattice::Usage| match u.hit_rate() {
        Some(r) => format!("{}%", (r * 100.0).round() as u64),
        None => "—".to_string(),
    };
    rows.push((
        String::new(),
        format!(
            "  {:<16}  {:<15}  {}",
            rate(&report.call),
            rate(&report.turn),
            rate(&report.session)
        ),
    ));
    rows.push((
        "cached".to_string(),
        format!(
            "  {:<16}  {:<15}  {}",
            thousands(report.call.cached),
            thousands(report.turn.cached),
            thousands(report.session.cached)
        ),
    ));
    rows.push((
        "prompt".to_string(),
        format!(
            "  {:<16}  {:<15}  {}",
            thousands(report.call.prompt),
            thousands(report.turn.prompt),
            thousands(report.session.prompt)
        ),
    ));
    rows.push((
        "written".to_string(),
        format!(
            "  {:<16}  {:<15}  {}",
            thousands(report.call.written),
            thousands(report.turn.written),
            thousands(report.session.written)
        ),
    ));
    rows.push((
        "calls".to_string(),
        format!(
            "  {:<16}  {:<15}  {}",
            report.call.calls, report.turn.calls, report.session.calls
        ),
    ));
    rows.push((String::new(), String::new()));
    rows.push((
        "written out".to_string(),
        match report.call.reasoning {
            0 => format!("{} tokens", thousands(report.call.output)),
            r => format!(
                "{} tokens, {} of it thinking",
                thousands(report.call.output),
                thousands(r)
            ),
        },
    ));
    // Source timestamps, not frontend observation time.
    if report.call.millis > 0 {
        let secs = report.call.millis as f64 / 1000.0;
        let rate = if secs > 0.0 {
            format!(" · {:.0} tok/s", report.call.output as f64 / secs)
        } else {
            String::new()
        };
        rows.push(("took".to_string(), format!("{secs:.2}s{rate}")));
    }
    if report.session.millis > 0 && report.session.calls > 0 {
        rows.push((
            "spent waiting".to_string(),
            format!(
                "{:.1}s over {} calls",
                report.session.millis as f64 / 1000.0,
                report.session.calls
            ),
        ));
    }
    rows
}

/// What a person needs before the picture: how full the window is and, once
/// automatic compaction has stopped, why, how far they can go on, and what to do.
/// A compaction that is running is on the activity line, which stays on screen.
pub(crate) fn summary(view: &dyn View, width: usize) -> Vec<Line<'static>> {
    // The rest of a longer error is in the event named below the picture.
    const REASON_ROWS: usize = 4;
    let line = |text: String, colour| {
        Line::from(Span::styled(
            format!("  {text}"),
            Style::default().fg(colour),
        ))
    };
    let mut out = Vec::new();
    let window = view.models().current().and_then(|m| m.window);
    if let (Some(report), Some(window)) = (view.usage(), window.filter(|w| *w > 0)) {
        let used = report.call.prompt;
        let percent = (used as f64 / window as f64 * 100.0).round() as u64;
        let (used, window) = (thousands(used), thousands(window));
        out.push(line(format!("{percent}% full · {used} of {window}"), FG));
        out.push(Line::default());
    }
    let status = view.compaction_status();
    let Some(failure) = status.and_then(|status| status.failure.as_ref()) else {
        return out;
    };
    let reason = lattice::view::error_text(&failure.message);
    let reason = wrap::Run::new(format!("Auto-compact paused: {reason}"), 0);
    let rows = wrap::wrap(&[reason], width.saturating_sub(4));
    let hidden = rows.len() > REASON_ROWS;
    for (at, row) in rows.into_iter().take(REASON_ROWS).enumerate() {
        let mut text: String = row.into_iter().map(|run| run.text).collect();
        if hidden && at + 1 == REASON_ROWS {
            text.push(ELLIPSIS);
        }
        out.push(line(text, WARM));
    }
    let mut advice = "Messages stop when nearly full".to_string();
    if !view.compacting() {
        advice.push_str(" · /compact tries again");
    }
    out.push(line(advice, FG));
    out.push(Line::default());
    out
}

pub(crate) fn picture(view: &dyn View, width: usize) -> Vec<Line<'static>> {
    let parts = view.composition();
    let Some(report) = view.usage() else {
        return Vec::new();
    };
    let (Some(window), true) = (
        view.models().current().and_then(|m| m.window),
        !parts.is_empty(),
    ) else {
        return Vec::new();
    };
    let measured: u64 = parts.iter().map(|(_, b)| b).sum();
    if window == 0 || measured == 0 {
        return Vec::new();
    }
    const ROWS: usize = 5;
    let cols = width.saturating_sub(6).clamp(20, 96);
    let per_cell = window.div_ceil((ROWS * cols) as u64).max(1);
    let mut cells: Vec<(char, Color)> = Vec::new();
    let mut legend: Vec<(&'static str, u64)> = Vec::new();
    for (kind, bytes) in &parts {
        let tokens = report.call.prompt * bytes / measured;
        legend.push((kind, tokens));
        let n = (tokens / per_cell) as usize;
        cells.extend(std::iter::repeat_n(('█', material_colour(kind)), n));
    }
    let total_cells = ROWS * cols;
    cells.truncate(total_cells);
    cells.resize(total_cells, ('·', Color::Rgb(52, 58, 74)));
    let mut out = Vec::new();
    for row in cells.chunks(cols) {
        let mut spans = vec![Span::styled("   ", Style::default())];
        for (ch, colour) in row {
            spans.push(Span::styled(ch.to_string(), Style::default().fg(*colour)));
        }
        out.push(Line::from(spans));
    }
    out.push(Line::default());
    let used = report.call.prompt;
    // One combined legend and growth table instead of repeating the names.
    let (turn, session) = view.growth();
    let scale = |kind: &str, list: &[(&'static str, u64)]| -> u64 {
        list.iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, b)| *b * report.call.prompt / measured.max(1))
            .unwrap_or(0)
    };
    let widest = legend.iter().map(|(k, _)| k.len()).max().unwrap_or(0);
    // The numbers and their headings come first; the bars get what is left.
    const NUMBERS: usize = 3 + 3 + 2 + 9 + 2 + 10 + 2 + 9;
    const BARS: usize = 16;
    let bars = match width.saturating_sub(NUMBERS + widest) {
        0..6 => 0,
        room => room.min(BARS),
    };
    out.push(Line::from(Span::styled(
        format!(
            "   {:<w$}  {:<bars$}{:>9}  {:>10}  {}",
            "",
            "",
            "in window",
            "this turn",
            "ever",
            w = widest + 3
        ),
        Style::default().fg(DIM),
    )));
    for (kind, tokens) in &legend {
        let share = *tokens as f64 / used.max(1) as f64;
        let (added, ever) = if accumulates(kind) {
            (
                thousands(scale(kind, &turn)),
                thousands(scale(kind, &session)),
            )
        } else {
            ("—".to_string(), "re-sent".to_string())
        };
        out.push(Line::from(vec![
            Span::styled("   █  ", Style::default().fg(material_colour(kind))),
            Span::styled(format!("{kind:<widest$}  "), Style::default().fg(FG)),
            Span::styled(
                match bars {
                    0 => String::new(),
                    _ => {
                        let most = (bars - 2) as f64;
                        let bar = "█".repeat((share * most).round().max(1.0) as usize);
                        format!("{bar:<bars$}")
                    }
                },
                Style::default().fg(material_colour(kind)),
            ),
            Span::styled(
                format!("{:>9}  {:>10}  {}", thousands(*tokens), added, ever),
                Style::default().fg(DIM),
            ),
        ]));
    }
    let note = "≈ split by size · ever = all that entered the window, condensed or not";
    for row in wrap::wrap(&[wrap::Run::new(note, 0)], width.saturating_sub(4).max(1)) {
        let row: String = row.into_iter().map(|run| run.text).collect();
        out.push(Line::from(Span::styled(
            format!("   {row}"),
            Style::default().fg(DIM),
        )));
    }
    // Show what each turn added, largest first. Keep the smaller-turn total.
    let history = view.history_growth();
    if history.records > 1 && !history.leaders.is_empty() {
        let biggest = history.leaders[0].1.max(1);
        let bar_w = width.saturating_sub(34).clamp(10, 40);
        out.push(Line::default());
        out.push(Line::from(Span::styled(
            "   what each turn added to the window",
            Style::default().fg(DIM),
        )));
        for (turn, grew) in &history.leaders {
            let fill = ((*grew as f64 / biggest as f64) * bar_w as f64).round() as usize;
            out.push(Line::from(vec![
                Span::styled(format!("   turn {turn:<4}"), Style::default().fg(DIM)),
                Span::styled(
                    format!("{:<bar_w$}", "█".repeat(fill.max(1))),
                    Style::default().fg(ACCENT),
                ),
                Span::styled(format!(" +{}", thousands(*grew)), Style::default().fg(FG)),
            ]));
        }
        if history.smaller_count > 0 {
            out.push(Line::from(Span::styled(
                format!(
                    "   {} smaller turns{:>w$} +{}",
                    history.smaller_count,
                    "",
                    thousands_wide(history.smaller_sum),
                    w = bar_w.saturating_sub(6)
                ),
                Style::default().fg(DIM),
            )));
        }
    }
    out.push(Line::default());
    out
}

fn material_colour(kind: &str) -> Color {
    match kind {
        "tool results" => LAND_MD,
        "model replies" => ACCENT,
        "tool declarations" => OCEAN_LT,
        "system prompt" => OCEAN_MD,
        "what you said" => ATMO,
        "thinking" => DIM,
        "condensed summaries" => LAND_LT,
        "tool calls" => LAND_DK,
        _ => DIM,
    }
}
