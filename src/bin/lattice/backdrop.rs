//! A light terminal gets a dark backdrop, because every color in `theme` is
//! made for a dark one. Lattice asks the terminal for its background once and
//! does not wait. The answer comes in as if it had been typed, so everything
//! typed passes through here, and the answer is taken out whenever it arrives.

use super::theme::{BACKDROP, ERR, FG};
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyModifiers};
use ratatui::crossterm::style::Colored;
use ratatui::style::Color;
use std::collections::VecDeque;
use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const QUESTION: &str = "\x1b]11;?\x07";
pub(super) const RESET_CURSOR: &str = "\x1b]112\x1b\\";

/// For a signal handler, which has no `Input` to ask.
static CURSOR_SET: AtomicBool = AtomicBool::new(false);
pub(super) fn cursor_is_set() -> bool {
    CURSOR_SET.load(Ordering::Acquire)
}

/// Put the backdrop under a finished frame. A dark terminal never gets here:
/// there `Reset` stays, and with it the terminal's own transparency.
pub(super) fn paint(frame: &mut Buffer) {
    for cell in &mut frame.content {
        if cell.bg == Color::Reset {
            cell.bg = BACKDROP;
        }
        // Colors that a light terminal picks to suit its own background.
        cell.fg = match cell.fg {
            Color::Reset => FG,
            Color::Red => ERR,
            own => own,
        };
    }
}

pub(super) trait Source {
    fn poll(&mut self, timeout: Duration) -> io::Result<bool>;
    fn read(&mut self) -> io::Result<Event>;
}

pub(super) struct Keyboard;

impl Source for Keyboard {
    fn poll(&mut self, timeout: Duration) -> io::Result<bool> {
        event::poll(timeout)
    }
    fn read(&mut self) -> io::Result<Event> {
        event::read()
    }
}

/// What the person does, without what the terminal says.
pub(super) struct Input<S = Keyboard> {
    source: S,
    /// Read, but not handed out yet.
    ready: VecDeque<Event>,
    /// `None` when nothing was asked, and once there is an answer.
    awaited: Option<Answer>,
    asked: Instant,
    light: bool,
    cursor_set: bool,
}

impl Input {
    /// Only where the answer can be read and used. Without colors (`NO_COLOR`)
    /// the text is in the terminal's own, which suits any background.
    pub fn ask(terminal: &mut impl Write) -> io::Result<Self> {
        let ask = cfg!(unix)
            && io::stdin().is_terminal()
            && io::stdout().is_terminal()
            && !Colored::ansi_color_disabled();
        if ask {
            terminal.write_all(QUESTION.as_bytes())?;
            terminal.flush()?;
        }
        Ok(Self::new(Keyboard, ask))
    }
}

impl<S: Source> Input<S> {
    /// How long after the question an answer is still kept from the shell.
    const PARTING: Duration = Duration::from_millis(500);

    fn new(source: S, asked: bool) -> Self {
        Self {
            source,
            ready: VecDeque::new(),
            awaited: asked.then(Answer::default),
            asked: Instant::now(),
            light: false,
            cursor_set: false,
        }
    }

    /// The next event, or `None` when `timeout` passes without one or the
    /// answer has come, which may change how the next frame looks.
    pub fn next(&mut self, timeout: Duration) -> io::Result<Option<Event>> {
        let awaited = self.awaited.is_some();
        while self.ready.is_empty() && self.look(timeout)? && self.awaited.is_some() == awaited {}
        Ok(self.ready.pop_front())
    }

    /// Take in what is already there. A quick answer comes while the
    /// conversation is being loaded, and then the first frame is right.
    pub fn settle(&mut self) -> io::Result<()> {
        while self.awaited.is_some() && self.look(Duration::ZERO)? {}
        Ok(())
    }

    /// Whether the next frame needs the backdrop. The cursor goes with it: on
    /// a light terminal it is usually black.
    pub fn backdrop(&mut self, terminal: &mut impl Write) -> io::Result<bool> {
        if self.light && !self.cursor_set {
            self.cursor_set = true;
            CURSOR_SET.store(true, Ordering::Release);
            if let Color::Rgb(r, g, b) = FG {
                write!(terminal, "\x1b]12;#{r:02x}{g:02x}{b:02x}\x1b\\")?;
                terminal.flush()?;
            }
        }
        Ok(self.light)
    }

    /// Before the terminal goes back to the shell: right after a start, the
    /// answer may still be on its way, and the shell would take it for typing.
    pub fn part(&mut self, terminal: &mut impl Write) -> io::Result<()> {
        if self.cursor_set {
            terminal.write_all(RESET_CURSOR.as_bytes())?;
            terminal.flush()?;
            CURSOR_SET.store(false, Ordering::Release);
        }
        while self.awaited.is_some() {
            let left = Self::PARTING.saturating_sub(self.asked.elapsed());
            if left.is_zero() || !self.look(left)? {
                break;
            }
        }
        Ok(())
    }

    /// Take in one event, or the silence after a possible part of the answer.
    /// `false` when there was neither.
    fn look(&mut self, timeout: Duration) -> io::Result<bool> {
        let patience = self.awaited.as_ref().and_then(Answer::patience);
        let answer = if self.source.poll(patience.unwrap_or(timeout))? {
            let event = self.source.read()?;
            match &mut self.awaited {
                Some(answer) => answer.hear(event, &mut self.ready),
                None => {
                    self.ready.push_back(event);
                    None
                }
            }
        } else {
            match &mut self.awaited {
                Some(answer) if patience.is_some() => answer.silence(&mut self.ready),
                _ => return Ok(false),
            }
        };
        if let Some(text) = answer {
            self.light = color(&text).is_some_and(is_light);
            self.awaited = None;
        }
        Ok(true)
    }
}

/// The answer, `ESC ] 11 ; rgb:… BEL` or `… ESC \`, as crossterm hands it over:
/// it does not know the sequence and makes keys of it. `ESC ]` is Alt+], BEL is
/// Ctrl+G, `ESC \` is Alt+\, and what is between them looks typed.
#[derive(Default)]
struct Answer {
    /// What came after `ESC ]`.
    text: String,
    /// The keys so far, as long as a person may have pressed them, and what
    /// came between them.
    held: Vec<Event>,
    /// After an Esc of its own, the next one is not Alt+] but `]`. That is so
    /// when the person pressed Esc just before, or on a slow serial line.
    after_escape: bool,
}

impl Answer {
    /// Nobody types this within the time that `patience` gives between keys.
    const OPENING: &'static str = "11;";
    const LONGEST: usize = 64;
    /// How much else may come before it is certain.
    const OTHERS: usize = 8;

    fn certain(&self) -> bool {
        self.text.starts_with(Self::OPENING)
    }

    /// Take one event. What belongs to the person goes on to `ready`; the text
    /// comes back when it is complete.
    fn hear(&mut self, event: Event, ready: &mut VecDeque<Event>) -> Option<String> {
        let key = match &event {
            Event::Key(key) => Some((key.code, key.modifiers)),
            _ => None,
        };
        let plain = match key {
            Some((KeyCode::Char(c), held)) if (held - KeyModifiers::SHIFT).is_empty() => Some(c),
            _ => None,
        };
        let escape = key == Some((KeyCode::Esc, KeyModifiers::NONE));
        let after_escape = self.after_escape;
        if key.is_some() {
            self.after_escape = escape;
        }

        if self.certain() {
            let ends = key == Some((KeyCode::Char('g'), KeyModifiers::CONTROL))
                || key == Some((KeyCode::Char('\\'), KeyModifiers::ALT))
                || after_escape && plain == Some('\\');
            match plain {
                _ if ends => {}
                _ if escape => return None,
                Some(c) if !after_escape && self.text.len() < Self::LONGEST => {
                    self.text.push(c);
                    return None;
                }
                // A resize or the mouse, in the middle of it.
                _ if key.is_none() => {
                    ready.push_back(event);
                    return None;
                }
                // Another key: the end is missing.
                _ => ready.push_back(event),
            }
            return Some(std::mem::take(&mut self.text));
        }

        if !self.held.is_empty() {
            let expected = Self::OPENING[self.text.len()..].chars().next();
            if plain.is_some() && plain == expected {
                self.text.extend(plain);
                self.held.push(event);
                if self.certain() {
                    let others = self.held.drain(..);
                    ready.extend(others.filter(|event| !matches!(event, Event::Key(_))));
                }
                return None;
            }
            // A resize or the mouse, in the middle of it. Not without end: a
            // mouse that keeps moving must not hold back what a person typed.
            if key.is_none() && self.held.len() < Self::OTHERS {
                self.held.push(event);
                return None;
            }
            self.silence(ready);
        }
        if key == Some((KeyCode::Char(']'), KeyModifiers::ALT))
            || after_escape && plain == Some(']')
        {
            self.held.push(event);
        } else {
            ready.push_back(event);
        }
        None
    }

    /// How long the next key may take, if there is one to wait for. A terminal
    /// sends its answer at once, but a slow line may cut it in two. Before the
    /// answer is certain, a person who pressed Alt+] waits as long to see it.
    fn patience(&self) -> Option<Duration> {
        match (self.certain(), self.held.is_empty()) {
            (true, _) => Some(Duration::from_secs(1)),
            (_, false) => Some(Duration::from_millis(250)),
            _ => None,
        }
    }

    /// Nothing more came. Either the answer ends here, or the keys were pressed
    /// by the person and go back.
    fn silence(&mut self, ready: &mut VecDeque<Event>) -> Option<String> {
        let certain = self.certain();
        let text = std::mem::take(&mut self.text);
        ready.extend(self.held.drain(..));
        certain.then_some(text)
    }
}

/// The red, green and blue of `11;rgb:RRRR/GGGG/BBBB`, from 0 to 1. Each part
/// has one to four digits and is a fraction of the largest number with as many.
/// `rgba` has a fourth part, which says nothing about the color.
fn color(answer: &str) -> Option<[f64; 3]> {
    let (form, parts) = answer.strip_prefix(Answer::OPENING)?.split_once(':')?;
    let parts = parts
        .split('/')
        .map(|digits| {
            let hex = digits.bytes().all(|b| b.is_ascii_hexdigit());
            if !hex || !(1..=4).contains(&digits.len()) {
                return None;
            }
            let largest = 16u32.pow(digits.len() as u32) - 1;
            let value = u32::from_str_radix(digits, 16).ok()?;
            Some(f64::from(value) / f64::from(largest))
        })
        .collect::<Option<Vec<_>>>()?;
    match (form, &parts[..]) {
        ("rgb", &[r, g, b]) | ("rgba", &[r, g, b, _]) => Some([r, g, b]),
        _ => None,
    }
}

/// The relative luminance of WCAG 2.
pub(super) fn luminance(rgb: [f64; 3]) -> f64 {
    let [r, g, b] = rgb.map(|part| {
        if part <= 0.04045 {
            part / 12.92
        } else {
            ((part + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// The contrast ratio of WCAG 2, from 1 to 21.
pub(super) fn contrast(a: f64, b: f64) -> f64 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// A background is light when black is easier to read on it than white.
fn is_light(rgb: [f64; 3]) -> bool {
    let background = luminance(rgb);
    contrast(background, 0.0) > contrast(background, 1.0)
}

#[cfg(test)]
#[path = "backdrop/tests.rs"]
mod tests;
