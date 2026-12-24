//! Tell a person who looked away that a turn ended or that Lattice waits for an
//! answer. What happened is read off the conversations on screen, so nothing
//! about it goes into the ledger or to a model.
use lattice::view::activity::Outcome;
use ratatui::crossterm::event::Event;
use std::collections::HashMap;
use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

#[path = "notify/mac.rs"]
mod mac;

const PREFERENCE: &str = "notify";

/// One conversation as it stands now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Standing {
    /// The permission request that waits for an answer.
    pub asks: Option<String>,
    /// The number of the last turn, if it has ended, and how.
    pub ended: Option<(usize, Outcome)>,
    /// The person interrupted that turn. The model may still have answered.
    pub by_hand: bool,
}

/// The most urgent comes last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum News {
    Finished,
    Failed,
    Asks,
}

impl News {
    /// It may show on a lock screen: nothing of the conversation is in it.
    fn text(self, project: &str) -> String {
        let what = match self {
            Self::Finished => "Lattice finished",
            Self::Failed => "Lattice stopped with an error",
            Self::Asks => "Lattice needs your answer",
        };
        match project {
            "" => what.to_string(),
            project => format!("{what} — {project}"),
        }
    }
}

/// How this terminal can be made to call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Way {
    /// It shows a system notification (OSC 9).
    System,
    /// The one that comes with macOS. The system shows the notification, and
    /// the bell rings as well.
    Mac { reports_focus: bool },
    /// It has a bell. What that does is up to its settings.
    Bell,
}

impl Way {
    pub fn of(variable: impl Fn(&str) -> Option<String>) -> Self {
        let is = |name: &str, known: &[&str]| {
            variable(name).is_some_and(|value| known.contains(&value.as_str()))
        };
        let inside = |name: &str| variable(name).is_some_and(|value| !value.is_empty());
        let remote = inside("SSH_TTY") || inside("SSH_CONNECTION");
        // The terminals inside Neovim, Vim and Emacs carry the name of the one
        // around them, but do not pass on what they do not know, and not
        // always the focus.
        let editor = ["NVIM", "VIM_TERMINAL", "INSIDE_EMACS"]
            .into_iter()
            .any(inside);
        // tmux and screen keep what they do not know from the terminal, but
        // not the variables that name it. ssh takes along only `TERM` and what
        // starts with `LC_`; without ssh, another terminal may have been
        // started from iTerm2 and carry its name.
        if inside("TMUX") || inside("STY") {
            Self::Bell
        } else if !editor
            && (is("TERM_PROGRAM", &["iTerm.app", "ghostty", "WezTerm"])
                || inside("SSH_TTY") && is("LC_TERMINAL", &["iTerm2"])
                || is("TERM", &["xterm-kitty", "xterm-ghostty"]))
        {
            Self::System
        } else if cfg!(target_os = "macos")
            && is("TERM_PROGRAM", &["Apple_Terminal"])
            // The person is at another machine
            && !remote
        {
            // Checked with this version. An older one may not do it, and then
            // it would seem that the person never looks away.
            let version = variable("TERM_PROGRAM_VERSION").unwrap_or_default();
            let version = version.split('.').next().unwrap_or_default().parse::<u32>();
            Self::Mac {
                reports_focus: !editor && version.is_ok_and(|version| version >= 470),
            }
        } else {
            Self::Bell
        }
    }
}

fn ring(out: &mut impl Write) -> io::Result<()> {
    out.write_all(b"\x07")?;
    out.flush()
}

/// What has been seen or told already, and whether anybody is looking.
pub(super) struct Watch {
    way: Way,
    mac: mac::Caller,
    known: HashMap<String, Standing>,
    /// `None` until the terminal has reported a focus.
    focused: Option<bool>,
    touched: Instant,
}

impl Watch {
    /// How long without a key counts as gone, where the focus is not reported.
    const GONE: Duration = Duration::from_secs(30);

    pub fn new(way: Way, now: Instant) -> Self {
        // Those that show notifications also report the focus.
        let reports = match way {
            Way::System => true,
            Way::Mac { reports_focus } => reports_focus,
            Way::Bell => false,
        };
        Self {
            way,
            mac: mac::Caller::default(),
            known: HashMap::new(),
            // The person has just started Lattice there.
            focused: reports.then_some(true),
            touched: now,
        }
    }

    pub fn event(&mut self, event: &Event, now: Instant) {
        match event {
            Event::FocusGained => self.focused = Some(true),
            Event::FocusLost => self.focused = Some(false),
            // Only the window with the focus gets these. The mouse can move
            // over one that has not.
            Event::Key(_) | Event::Paste(_) => {
                self.touched = now;
                self.focused = self.focused.map(|_| true);
            }
            Event::Mouse(_) => self.touched = now,
            Event::Resize(..) => {}
        }
    }

    /// Compare a conversation with the last look at it. The first look only
    /// takes note: what is there already happened before.
    pub fn look(&mut self, stream: &str, stands: Standing, now: Instant) -> Option<News> {
        let away = match self.focused {
            Some(focused) => !focused,
            None => now.saturating_duration_since(self.touched) >= Self::GONE,
        };
        let Some(known) = self.known.get_mut(stream) else {
            self.known.insert(stream.to_string(), stands);
            return None;
        };
        let ended = stands.ended.filter(|_| stands.ended != known.ended);
        // Something else may run in between, such as a change of the model. The
        // turn that ended before is still the same one.
        known.ended = stands.ended.or(known.ended);
        let ended = match ended {
            None => None,
            Some(_) if stands.by_hand => None,
            Some((_, Outcome::Done)) => Some(News::Finished),
            Some(_) => Some(News::Failed),
        };
        let asks = stands.asks.is_some() && stands.asks != known.asks;
        // Without a report of the focus, somebody who pressed a key a moment
        // ago may be gone all the same. The question waits, so it can wait to
        // be told too.
        if away || self.focused.is_some() || !asks {
            known.asks = stands.asks;
        }
        let news = asks.then_some(News::Asks).max(ended);
        news.filter(|_| away)
    }

    pub fn tell(&mut self, news: News, project: &str, out: &mut impl Write) -> io::Result<()> {
        let text = news.text(&name(project));
        match self.way {
            Way::System => {
                write!(out, "\x1b]9;{text}\x1b\\")?;
                out.flush()
            }
            Way::Mac { .. } => {
                self.mac.show(&text);
                ring(out)
            }
            Way::Bell => ring(out),
        }
    }
}

/// Tell the most urgent news of all conversations, if there is any to tell.
pub(super) fn call<'a>(
    watch: &mut Watch,
    standings: impl Iterator<Item = (&'a str, Standing)>,
    now: Instant,
    preferences: Option<&Path>,
    project: &str,
    out: &mut impl Write,
) -> io::Result<()> {
    watch.mac.reap();
    let news = standings
        .filter_map(|(stream, stands)| watch.look(stream, stands, now))
        .max();
    match news {
        Some(news) if wanted(preferences) => watch.tell(news, project, out),
        _ => Ok(()),
    }
}

/// The last part of the path. A directory can have any name, and this one goes
/// to the terminal, and is read as it is shown.
fn name(project: &str) -> String {
    let leaf = Path::new(project).file_name().unwrap_or_default();
    let leaf = leaf.to_string_lossy();
    let leaf: String = leaf.chars().filter(|c| !c.is_control()).collect();
    lattice::view::printable(&leaf).chars().take(60).collect()
}

/// On unless it was turned off.
pub(super) fn wanted(preferences: Option<&Path>) -> bool {
    preferences.is_none_or(|path| lattice::preferences::load_from(path)[PREFERENCE] != false)
}

/// `/notify`, `/notify on` and `/notify off`.
pub(super) fn command(argument: &str, preferences: Option<&Path>) -> String {
    let state = |on| {
        if on {
            "Notifications are on. /notify off turns them off."
        } else {
            "Notifications are off. /notify on turns them on."
        }
    };
    let on = match argument {
        "" => return state(wanted(preferences)).into(),
        "on" => true,
        "off" => false,
        _ => return "usage: /notify [on|off]".into(),
    };
    let Some(path) = preferences else {
        return "no home directory to save preferences in".into();
    };
    match lattice::preferences::set_in(path, PREFERENCE, on.into()) {
        Ok(_) => state(on).into(),
        Err(problem) => format!("Not saved: {problem}"),
    }
}

#[cfg(test)]
#[path = "notify/tests.rs"]
mod tests;
