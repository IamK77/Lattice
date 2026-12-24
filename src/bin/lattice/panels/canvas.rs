//! Rows of a panel that is more than a table: text that wraps, and lines that
//! are cut to fit.
use crate::terminal_host::{
    text::{clip, ELLIPSIS},
    theme::{CODE_BG, DIM, FG},
};
use lattice::wrap;
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

pub(super) struct Canvas {
    pub width: usize,
    pub rows: Vec<Line<'static>>,
}
impl Canvas {
    pub fn new(width: usize) -> Self {
        Self {
            width: width.max(1),
            rows: Vec::new(),
        }
    }
    pub fn blank(&mut self) {
        self.rows.push(Line::default());
    }
    pub fn text(&mut self, text: impl AsRef<str>, style: Style) {
        for line in text.as_ref().lines() {
            for runs in wrap::wrap(&[wrap::Run::new(line, 0)], self.width) {
                self.rows.push(Line::from(Span::styled(
                    runs.into_iter().map(|run| run.text).collect::<String>(),
                    style,
                )));
            }
        }
    }
    pub fn single(&mut self, text: impl AsRef<str>, style: Style) {
        let safe: String = text.as_ref().chars().filter(|c| !c.is_control()).collect();
        let clipped = if self.width < wrap::char_cols(ELLIPSIS) {
            safe.chars()
                .next()
                .filter(|c| wrap::char_cols(*c) <= self.width)
                .map(|c| c.to_string())
                .unwrap_or_default()
        } else {
            clip(&safe, self.width)
        };
        self.rows.push(Line::from(Span::styled(clipped, style)));
    }
    /// One of a list, whole: it goes on in the next row, further in.
    pub fn entry(&mut self, text: impl AsRef<str>, style: Style) {
        let text = lattice::view::printable(text.as_ref()).replace('\n', r"\u{a}");
        let inset = if self.width > 8 { 4 } else { 0 };
        for (row, runs) in wrap::wrap(&[wrap::Run::new(&text, 0)], self.width - inset)
            .into_iter()
            .enumerate()
        {
            let row = if row == 0 { inset / 2 } else { inset };
            let text: String = runs.into_iter().map(|run| run.text).collect();
            let text = format!("{}{text}", " ".repeat(row));
            self.rows.push(Line::from(Span::styled(text, style)));
        }
    }
    pub fn heading(&mut self, text: impl AsRef<str>) {
        self.text(text, Style::default().fg(FG).add_modifier(Modifier::BOLD));
    }
    pub fn note(&mut self, text: impl AsRef<str>) {
        self.text(text, Style::default().fg(DIM));
    }
    pub fn code(&mut self, text: impl AsRef<str>) {
        self.text(text, Style::default().fg(FG).bg(CODE_BG));
    }
}

pub(super) fn inset_rows(rows: Vec<Line<'static>>, inset: usize) -> Vec<Line<'static>> {
    rows.into_iter()
        .map(|mut row| {
            row.spans.insert(0, Span::raw(" ".repeat(inset)));
            row
        })
        .collect()
}
