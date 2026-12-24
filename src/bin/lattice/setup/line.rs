//! The prompts that take text. Inquire fixes its keys inside the crate and
//! types a `u` for Ctrl-U, so these read their own keys and keep its look.
use super::screen::{self, Row};
use lattice::editor::{Editor, InputLayout};
use ratatui::crossterm::{
    event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    style::Color,
};

/// What a key press asks of the page around the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Press {
    Stay,
    Submit,
    Back,
    Cancel,
}

/// One line of text with its suggestions. No `Debug`: the text can be a key.
pub(super) struct Line {
    editor: Editor,
    masked: bool,
    suggestions: Vec<String>,
    chosen: Option<usize>,
    error: Option<String>,
}
impl Line {
    pub fn text(initial: &str, suggestions: Vec<String>) -> Self {
        let mut editor = Editor::new();
        editor.set(initial);
        Self {
            editor,
            masked: false,
            suggestions,
            chosen: None,
            error: None,
        }
    }
    pub fn secret() -> Self {
        Self {
            masked: true,
            ..Self::text("", vec![])
        }
    }
    pub fn options(&self) -> usize {
        self.suggestions.len()
    }
    /// What Enter submits: the highlighted suggestion, or else the text.
    pub fn answer(&self) -> String {
        self.highlighted()
            .unwrap_or_else(|| self.editor.text().into())
    }
    pub fn refuse(&mut self, error: String) {
        self.error = Some(error);
    }
    pub fn accept(&mut self, shown: &str) {
        self.error = None;
        self.edit().set(shown);
    }
    fn edit(&mut self) -> &mut Editor {
        self.chosen = None;
        &mut self.editor
    }
    fn matching(&self) -> Vec<&str> {
        let query = self.editor.text().to_ascii_lowercase();
        self.suggestions
            .iter()
            .filter(|s| s.to_ascii_lowercase().contains(&query))
            .map(String::as_str)
            .collect()
    }
    fn highlighted(&self) -> Option<String> {
        self.matching().get(self.chosen?).map(|s| (*s).into())
    }
    fn up(&mut self, by: usize) {
        self.chosen = self.chosen.and_then(|i| i.checked_sub(by));
    }
    fn down(&mut self, by: usize) {
        let last = self.matching().len().checked_sub(1);
        self.chosen = last.map(|last| self.chosen.map_or(by - 1, |i| i + by).min(last));
    }

    /// Whether the paste was taken. Every prompt asks for a single value, and
    /// what stands in several lines can be an address with its key, which this
    /// one would show. The line break that a copied line ends with is no value.
    #[must_use]
    pub fn paste(&mut self, text: &str) -> bool {
        let text = text.trim_matches(['\r', '\n']);
        if text.chars().any(char::is_control) {
            return false;
        }
        self.error = None;
        self.edit().insert_str(text);
        true
    }
    /// `page` is how many suggestions are on the screen at once.
    pub fn press(&mut self, key: KeyEvent, page: usize) -> Press {
        // Windows reports the release of a key as well.
        if key.kind != KeyEventKind::Press {
            return Press::Stay;
        }
        // AltGr arrives as Ctrl and Alt together and does type a character.
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Enter => return Press::Submit,
            KeyCode::Esc => return Press::Back,
            KeyCode::Char('j') if ctrl => return Press::Submit,
            KeyCode::Char('d' | 'g') if ctrl => return Press::Back,
            KeyCode::Char('c') if ctrl => return Press::Cancel,
            KeyCode::Char('u') if ctrl => self.edit().clear(),
            KeyCode::Char('p') if ctrl => self.up(1),
            KeyCode::Char('n') if ctrl => self.down(1),
            KeyCode::Up => self.up(1),
            KeyCode::Down => self.down(1),
            KeyCode::PageUp => self.up(page),
            KeyCode::PageDown => self.down(page),
            KeyCode::Tab => {
                if let Some(suggestion) = self.highlighted() {
                    self.edit().set(suggestion);
                }
            }
            KeyCode::Backspace => self.edit().backspace(),
            KeyCode::Delete if ctrl => {
                let from = self.editor.cursor();
                self.edit().word_right();
                while self.editor.cursor() > from {
                    self.editor.backspace();
                }
            }
            KeyCode::Delete => self.edit().delete(),
            KeyCode::Left if ctrl => self.editor.word_left(),
            KeyCode::Right if ctrl => self.editor.word_right(),
            KeyCode::Left => self.editor.left(),
            KeyCode::Right => self.editor.right(),
            KeyCode::Home => self.editor.home(),
            KeyCode::End => self.editor.end(),
            KeyCode::Char(c) if !ctrl => self.edit().insert(c),
            _ => {}
        }
        Press::Stay
    }

    /// The rows of the prompt, and the row and column of the caret in them.
    pub fn rows(
        &self,
        message: &str,
        help: &str,
        columns: usize,
        page: usize,
    ) -> (Vec<Row>, (usize, usize)) {
        let mut rows: Vec<Row> = vec![];
        if let Some(error) = &self.error {
            let error = screen::hang(error, columns, "  ");
            rows.extend(colored(Color::Red, &format!("# {error}")));
        }
        let (text, at) = (self.editor.text(), self.editor.cursor());
        let (value, at) = if self.masked {
            let before = text.char_indices().take_while(|(i, _)| *i < at).count();
            ("*".repeat(text.chars().count()), before)
        } else {
            (text.to_owned(), at)
        };
        let question = format!("? {} ", screen::hang(message, columns, "  "));
        let layout = InputLayout::new(&format!("{question}{value}"), columns.saturating_sub(1));
        let (row, column) = layout.position(question.len() + at);
        let caret = (rows.len() + row, column);
        for (i, mut row) in layout.rows.into_iter().enumerate() {
            let rest = row.split_off(usize::from(i == 0));
            rows.push(vec![(Color::Green, row), (Color::Reset, rest)]);
        }
        let found = self.matching();
        let start = self
            .chosen
            .map_or(0, |i| i.saturating_sub(page / 2))
            .min(found.len().saturating_sub(page));
        for (i, suggestion) in found.iter().enumerate().skip(start).take(page) {
            let (color, mark) = if self.chosen == Some(i) {
                (Color::Cyan, '>')
            } else if i == start && i > 0 {
                (Color::Reset, '^')
            } else if i + 1 == start + page && i + 1 < found.len() {
                (Color::Reset, 'v')
            } else {
                (Color::Reset, ' ')
            };
            rows.push(vec![(color, format!("{mark} {suggestion}"))]);
        }
        let help = screen::hang(help, columns, " ");
        rows.extend(colored(Color::Cyan, &format!("[{help}]")));
        (rows, caret)
    }
}
fn colored(color: Color, text: &str) -> Vec<Row> {
    text.lines()
        .map(|line| vec![(color, line.to_owned())])
        .collect()
}

#[cfg(test)]
#[path = "line_tests.rs"]
mod tests;
