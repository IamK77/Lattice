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
use lattice::undo::{DoneSince, Plan, Point, Ran, What};
use lattice::view::{UndoPanel, UndoStage, UndoWay, View};
use lattice::wrap;
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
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
    let Some(panel) = view.undo_panel() else {
        return &["Esc close"];
    };
    match (&panel.stage, panel.ways.len()) {
        (UndoStage::Choosing, _) if panel.from.is_some() => &[
            "↑↓ choose",
            "Enter look at it",
            "Ctrl-O the one before",
            "Esc close",
        ],
        (UndoStage::Arrived { .. }, _) => {
            &["Ctrl-O the one before", "PgUp/PgDn scroll", "Esc go on"]
        }
        (UndoStage::Choosing, _) => &["↑↓ choose", "Enter look at it", "Esc close"],
        (UndoStage::Confirming(_), 0) | (UndoStage::Looking, _) => {
            &["PgUp/PgDn scroll", "Esc list"]
        }
        (UndoStage::Confirming(_), 1) => &["y go back", "PgUp/PgDn scroll", "Esc list"],
        (UndoStage::Confirming(_), _) => &[
            "y go back",
            "Tab choose what",
            "PgUp/PgDn scroll",
            "Esc list",
        ],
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
        UndoStage::Choosing => "Back to before which message?".to_string(),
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
        UndoStage::Arrived { .. } => {
            "You are in a new conversation, from before that message".into()
        }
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
            ways(panel, &mut out);
            let is_undo = chosen.is_some_and(|point| matches!(point.what, What::Undone { .. }));
            confirm(plan, panel.chosen_way(), is_undo, &short, &mut out);
            if let Some(why) = panel.only_files {
                out.blank();
                out.note(why);
            }
        }
        UndoStage::Done(done) => {
            result(done, &short, &mut out);
            if went_back(done) > 0 {
                out.blank();
                out.note("This is in /undo as well, to be taken back itself.");
            }
        }
        UndoStage::Arrived { files, done_since } => {
            out.note(
                "The message is in the input again: type on, and this page closes. The \
                 conversation as it was is kept. Ctrl-O goes back to it, now or later in /undo.",
            );
            if let Some(files) = files {
                out.blank();
                result(files, &short, &mut out);
            }
            arrived(done_since, &short, &mut out);
        }
    }
    inset_rows(out.rows, inset)
}

fn list(panel: &UndoPanel, now: &ZonedDateTime, out: &mut Canvas) {
    if panel.points.is_empty() {
        out.note("You have not said anything yet.");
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
    if panel.from.is_some() {
        out.blank();
        out.note(
            "This conversation goes on from an earlier point of another one. Ctrl-O opens that.",
        );
    }
}

fn called(way: UndoWay) -> &'static str {
    match way {
        UndoWay::Both => "Files and conversation",
        UndoWay::Conversation => "Only the conversation",
        UndoWay::Files => "Only the files",
    }
}

/// All of them side by side, or where that is too wide the one that is chosen.
fn ways(panel: &UndoPanel, out: &mut Canvas) {
    let Some(chosen) = panel.chosen_way() else {
        return;
    };
    let on = Style::default()
        .fg(FG)
        .add_modifier(Modifier::BOLD | Modifier::REVERSED);
    let names = panel.ways.iter().map(|way| format!(" {} ", called(*way)));
    let names: Vec<_> = names.collect();
    let all: usize = names.iter().map(|name| wrap::str_cols(name) + 2).sum();
    if all <= out.width {
        let spans = panel.ways.iter().zip(names).flat_map(|(way, name)| {
            let style = match *way == chosen {
                true => on,
                false => Style::default().fg(DIM),
            };
            [Span::styled(name, style), Span::raw("  ")]
        });
        out.rows.push(Line::from(spans.collect::<Vec<_>>()));
    } else {
        out.single(format!("\u{2039} {} \u{203a}", called(chosen)), on);
    }
    out.blank();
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

fn confirm(
    plan: &Plan,
    way: Option<UndoWay>,
    is_undo: bool,
    short: &dyn Fn(&Path) -> String,
    out: &mut Canvas,
) {
    let plain = Style::default().fg(FG);
    let warn = Style::default().fg(WARM);
    let (removed, back): (Vec<_>, Vec<_>) = plan.back.iter().partition(|file| file.to.is_none());
    let (again, back): (Vec<_>, Vec<_>) = back.into_iter().partition(|file| file.from.is_none());
    if matches!(way, Some(UndoWay::Both | UndoWay::Conversation)) {
        out.text(
            "A new conversation goes on from there, with this message in the input. The one you \
             are in is kept.",
            plain,
        );
        out.note(
            "It starts without the permissions, timers, watches and side conversations of this one.",
        );
        out.blank();
    }
    if way == Some(UndoWay::Conversation) {
        let changed = plan.back.len() + plan.left.len();
        if changed > 0 {
            let stay = if changed == 1 { "stays" } else { "stay" };
            let files = count(changed, "changed file");
            let title = format!("{files} {stay} as now. The model is told");
            out.text(title, warn);
            let left = plan.left.iter().map(|left| &left.path);
            let all: Vec<_> = plan
                .back
                .iter()
                .map(|back| &back.path)
                .chain(left)
                .collect();
            names(all.iter().map(|path| short(path)), out);
        }
        since(plan, short, out);
        return;
    }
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
    since(plan, short, out);
}

/// What else was done, which no way takes back.
fn since(plan: &Plan, short: &dyn Fn(&Path) -> String, out: &mut Canvas) {
    let warn = Style::default().fg(WARM);
    let mut elsewhere = DoneSince::default();
    for other in &plan.elsewhere {
        elsewhere.add(other.done.clone());
    }
    if !elsewhere.files.is_empty() {
        out.blank();
        let files = count(elsewhere.files.len(), "file");
        out.text(
            format!(
                "{files} changed in another conversation since then. That can be taken back only \
                 there"
            ),
            warn,
        );
        names(elsewhere.files.iter().map(|path| short(path)), out);
    }
    elsewhere.add(DoneSince {
        files: Vec::new(),
        commands: plan.commands.clone(),
        experts: plan.experts,
    });
    ran(&elsewhere.commands, elsewhere.experts, out);
}

fn ran(commands: &[Ran], experts: usize, out: &mut Canvas) {
    let warn = Style::default().fg(WARM);
    if !commands.is_empty() {
        out.blank();
        let title = format!(
            "{} ran since then. What they changed, sent or installed stays",
            count(commands.len(), "command")
        );
        out.text(title, warn);
        names(commands.iter().map(|ran| ran.command.clone()), out);
    }
    if experts > 0 {
        out.blank();
        let experts = count(experts, "expert");
        out.text(
            format!("{experts} worked since then. What they changed stays"),
            warn,
        );
    }
}

/// What is not as it was at the point that this conversation goes on from.
fn arrived(done: &DoneSince, short: &dyn Fn(&Path) -> String, out: &mut Canvas) {
    let warn = Style::default().fg(WARM);
    if !done.files.is_empty() {
        let is = if done.files.len() == 1 { "is" } else { "are" };
        let files = count(done.files.len(), "file");
        out.blank();
        out.text(
            format!("{files} {is} different now. The model is told"),
            warn,
        );
        names(done.files.iter().map(|path| short(path)), out);
    }
    ran(&done.commands, done.experts, out);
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
}

#[cfg(test)]
#[path = "undo/tests.rs"]
mod tests;
