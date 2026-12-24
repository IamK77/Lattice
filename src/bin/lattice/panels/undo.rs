//! What `/undo` shows: the points to go back to, what would happen, and what
//! became of it.
use std::path::Path;

use super::canvas::{inset_rows, Canvas};
use crate::terminal_host::{
    text::clip,
    theme::{ACCENT, CODE_BG, DIM, ERR, FG, WARM},
    undo_controls::words,
};
use jiff::{tz::TimeZone, Timestamp, ZonedDateTime};
use lattice::undo::{Plan, Point, What};
use lattice::view::{UndoPanel, UndoStage, View};
use lattice::wrap;
use ratatui::{
    style::{Modifier, Style},
    text::Line,
};
use serde_json::Value;

const MAX_WIDTH: usize = 116;
/// So many points are shown around the one that is chosen
const POINTS: usize = 12;

pub(crate) fn lines(view: &dyn View, width: usize) -> Vec<Line<'static>> {
    let now = Timestamp::now().to_zoned_datetime(TimeZone::system());
    render(view.undo_panel(), view.workspace(), &now, width)
}

pub(crate) fn keys(view: &dyn View) -> &'static [&'static str] {
    match view.undo_panel().map(|panel| &panel.stage) {
        Some(UndoStage::Choosing) => &["↑↓ choose", "Enter look at it", "Esc close"],
        Some(UndoStage::Confirming(plan)) if plan.changes_something() => {
            &["y take back", "PgUp/PgDn scroll", "Esc list"]
        }
        Some(UndoStage::Confirming(_) | UndoStage::Looking) => &["PgUp/PgDn scroll", "Esc list"],
        _ => &["PgUp/PgDn scroll", "Esc close"],
    }
}

fn render(
    panel: Option<&UndoPanel>,
    workspace: &str,
    now: &ZonedDateTime,
    width: usize,
) -> Vec<Line<'static>> {
    let Some(panel) = panel.filter(|_| width > 0) else {
        return Vec::new();
    };
    let inset = if width > 2 { 2 } else { 0 };
    let mut out = Canvas::new(width.saturating_sub(inset * 2).clamp(1, MAX_WIDTH));
    // The common panel viewport pins the first two rows.
    out.heading("Undo");
    let chosen = panel.points.get(panel.selected);
    let name = chosen.map(|point| words(&point.what)).unwrap_or_default();
    let before = format!("back to before \u{201c}{name}\u{201d}");
    let second = match &panel.stage {
        UndoStage::Reading => "Looking at the conversation\u{2026}".to_string(),
        UndoStage::Choosing => "Take back what Write and Edit changed. Since when?".to_string(),
        UndoStage::Looking => format!("Looking at the files: {before}\u{2026}"),
        UndoStage::Confirming(_) => format!("What happens if you go {before}:"),
        UndoStage::Working => format!("Going {before}\u{2026}"),
        UndoStage::Done(done) => match went_back(done) {
            0 if done["directories"]
                .as_array()
                .is_some_and(|all| !all.is_empty()) =>
            {
                "Only folders were left to remove".to_string()
            }
            0 => "Nothing went back".to_string(),
            _ => format!("Went {before}"),
        },
    };
    out.single(second, Style::default().fg(DIM));
    out.blank();
    if let Some(problem) = &panel.problem {
        out.text(problem, Style::default().fg(ERR));
        out.blank();
    }
    let short = |path: &Path| {
        let within = path.strip_prefix(workspace).ok();
        let within = within.filter(|path| !path.as_os_str().is_empty());
        within.unwrap_or(path).display().to_string()
    };
    match &panel.stage {
        UndoStage::Reading | UndoStage::Looking | UndoStage::Working => {}
        UndoStage::Choosing => list(panel, now, &mut out),
        UndoStage::Confirming(plan) => {
            let is_undo = chosen.is_some_and(|point| matches!(point.what, What::Undone { .. }));
            confirm(plan, is_undo, &short, &mut out)
        }
        UndoStage::Done(done) => result(done, &short, &mut out),
    }
    inset_rows(out.rows, inset)
}

fn list(panel: &UndoPanel, now: &ZonedDateTime, out: &mut Canvas) {
    if panel.points.is_empty() {
        out.note("You have not said anything yet.");
        return;
    }
    let last = panel.points.len().saturating_sub(POINTS);
    let start = panel.selected.saturating_sub(POINTS / 2).min(last);
    let times: Vec<_> = panel
        .points
        .iter()
        .map(|point| time(&point.time, now))
        .collect();
    let shown = start..(start + POINTS).min(panel.points.len());
    let column = times[shown.clone()].iter().map(String::len).max();
    for at in shown {
        let point = &panel.points[at];
        let is_chosen = at == panel.selected;
        let style = match is_chosen {
            true => Style::default()
                .fg(ACCENT)
                .bg(CODE_BG)
                .add_modifier(Modifier::BOLD),
            false if point.files == 0 => Style::default().fg(DIM),
            false => Style::default().fg(FG),
        };
        let marker = if is_chosen { ">" } else { " " };
        let time = format!("{marker} {:<1$}  ", times[at], column.unwrap_or(0));
        out.single(row(&time, point, out.width), style);
    }
    let more = panel.points.len() - (start + POINTS).min(panel.points.len());
    if more > 0 {
        out.note(format!("  {more} more before that"));
    }
}

/// The number of files stands at the right, where there is room for it.
fn row(time: &str, point: &Point, width: usize) -> String {
    let files = match point.files {
        0 => String::new(),
        files => format!("  {}", count(files, "file")),
    };
    let room = width.saturating_sub(wrap::str_cols(time) + files.len());
    let text = words(&point.what);
    if room < 12 {
        return format!("{time}{text}");
    }
    let text = clip(&text, room);
    let gap = " ".repeat(room.saturating_sub(wrap::str_cols(&text)));
    format!("{time}{text}{gap}{files}")
}

/// Of today only the time, and the day as well for what is older.
fn time(text: &str, now: &ZonedDateTime) -> String {
    let Ok(at) = text.parse::<Timestamp>() else {
        return String::new();
    };
    let at = at.to_zoned_datetime(now.time_zone().clone());
    let format = match (at.date() == now.date(), at.year() == now.year()) {
        (true, _) => "%H:%M",
        (false, true) => "%m-%d %H:%M",
        (false, false) => "%Y-%m-%d %H:%M",
    };
    at.strftime(format).to_string()
}

fn count(n: usize, what: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{n} {what}{s}")
}

fn names(names: impl Iterator<Item = String>, out: &mut Canvas) {
    for name in names {
        out.entry(name, Style::default().fg(DIM));
    }
}

/// Files that stay, each with the reason below it.
fn stays(files: impl Iterator<Item = (String, String)>, out: &mut Canvas) {
    for (name, why) in files {
        out.entry(name, Style::default().fg(DIM));
        out.entry(format!("  {why}"), Style::default().fg(DIM));
    }
}

fn confirm(plan: &Plan, is_undo: bool, short: &dyn Fn(&Path) -> String, out: &mut Canvas) {
    let plain = Style::default().fg(FG);
    let warn = Style::default().fg(WARM);
    let (removed, back): (Vec<_>, Vec<_>) = plan.back.iter().partition(|file| file.to.is_none());
    let (again, back): (Vec<_>, Vec<_>) = back.into_iter().partition(|file| file.from.is_none());
    if !plan.changes_something() {
        out.text("No file goes back.", plain);
    }
    if !back.is_empty() {
        let (what, them) = match back.len() {
            1 => ("1 file goes back to what was in it".to_string(), "it"),
            n => (format!("{n} files go back to what was in them"), "them"),
        };
        let when = match is_undo {
            true => "before that undo".to_string(),
            false => format!("before Write and Edit changed {them}"),
        };
        out.text(format!("{what} {when}"), plain);
        names(back.iter().map(|file| short(&file.path)), out);
    }
    if !again.is_empty() {
        let comes = if again.len() == 1 { "comes" } else { "come" };
        let files = count(again.len(), "file");
        out.text(format!("{files} {comes} back that is not there now"), plain);
        names(again.iter().map(|file| short(&file.path)), out);
    }
    if !removed.is_empty() {
        let is = if removed.len() == 1 { "is" } else { "are" };
        let files = count(removed.len(), "new file");
        out.text(format!("{files} {is} removed"), plain);
        names(removed.iter().map(|file| short(&file.path)), out);
    }
    if !plan.directories.is_empty() {
        let directories = count(plan.directories.len(), "folder");
        let is = if plan.directories.len() == 1 {
            "is"
        } else {
            "are"
        };
        out.text(
            format!("{directories} made for new files {is} removed, if nothing else is in it"),
            plain,
        );
        names(plan.directories.iter().map(|path| short(path)), out);
    }
    if !plan.left.is_empty() {
        let stay = if plan.left.len() == 1 {
            "stays"
        } else {
            "stay"
        };
        out.blank();
        out.text(
            format!("{} {stay} as now", count(plan.left.len(), "file")),
            warn,
        );
        let left = plan.left.iter();
        stays(
            left.map(|left| (short(&left.path), left.why.to_string())),
            out,
        );
    }
    if !plan.commands.is_empty() {
        out.blank();
        let title = format!(
            "{} ran since then. What they changed, sent or installed stays",
            count(plan.commands.len(), "command")
        );
        out.text(title, warn);
        names(plan.commands.iter().cloned(), out);
    }
    if plan.experts > 0 {
        out.blank();
        let experts = count(plan.experts, "expert");
        out.text(
            format!("{experts} worked since then. What they changed stays"),
            warn,
        );
    }
}

fn went_back(done: &Value) -> usize {
    let files = done["files"].as_array().into_iter().flatten();
    files.filter(|file| file["done"] == true).count()
}

fn result(done: &Value, short: &dyn Fn(&Path) -> String, out: &mut Canvas) {
    if let Some(error) = done["error"].as_str() {
        out.text(
            format!("Nothing was changed: {error}"),
            Style::default().fg(ERR),
        );
        return;
    }
    let files = done["files"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let path = |path: &Value| short(Path::new(path.as_str().unwrap_or_default()));
    let (back, left): (Vec<_>, Vec<_>) = files.iter().partition(|file| file["done"] == true);
    if !files.is_empty() {
        let title = format!("{} went back.", count(back.len(), "file"));
        out.text(title, Style::default().fg(FG));
    }
    let removed = |file: &Value| match file["removed"] == true {
        true => format!("{} (removed)", path(&file["path"])),
        false => path(&file["path"]),
    };
    names(back.iter().map(|file| removed(file)), out);
    let directories = done["directories"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if !directories.is_empty() {
        let title = format!("{} removed.", count(directories.len(), "folder"));
        out.text(title, Style::default().fg(FG));
        names(directories.iter().map(path), out);
    }
    if !left.is_empty() {
        let stayed = format!("{} stayed as before", count(left.len(), "file"));
        out.blank();
        out.text(stayed, Style::default().fg(WARM));
        let why = |file: &Value| file["why"].as_str().unwrap_or_default().to_string();
        stays(
            left.iter().map(|file| (path(&file["path"]), why(file))),
            out,
        );
    }
    if !back.is_empty() {
        out.blank();
        out.note("This is in /undo as well, to be taken back itself.");
    }
}

#[cfg(test)]
#[path = "undo/tests.rs"]
mod tests;
