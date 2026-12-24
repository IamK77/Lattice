//! Inquire owns the menus and `line` the prompts that take text; Screen owns the
//! bounded setup-only display lifetime.
use super::{
    i18n::{self, Id as M, Language},
    input::Field,
    line::{Line, Press},
    screen::{self, Screen},
    Error, Questions, Result,
};
use inquire::{error::InquireError, Confirm, MultiSelect, Select};
use ratatui::crossterm::event::{self, Event};

pub struct Terminal {
    language: Language,
    screen: Screen,
    title: M,
    context: Vec<String>,
    notes: Vec<String>,
}
impl Terminal {
    pub fn new(language: Language) -> std::io::Result<Self> {
        Ok(Self {
            language,
            screen: Screen::enter()?,
            title: M::PageTitle,
            context: vec![],
            notes: vec![],
        })
    }
    pub fn close(&mut self) -> std::io::Result<()> {
        self.screen.close()
    }
    pub fn pending_notes(&self) -> &[String] {
        &self.notes
    }
    fn dimensions(&self) -> Result<(usize, usize)> {
        let size = self.screen.size().map_err(io_error)?;
        if size.0 < 40 || size.1 < 14 {
            return Err(Error::Failed(self.label(M::SmallTerminal)));
        }
        Ok(size)
    }
    fn render_config(&self) -> inquire::ui::RenderConfig<'static> {
        inquire::ui::RenderConfig::default().with_canceled_prompt_indicator(
            inquire::ui::Styled::new(i18n::phrase(self.language, M::Back)),
        )
    }
    fn header(&self, width: usize) -> Vec<String> {
        let title = if self.title == M::PageTitle {
            self.label(M::PageTitle)
        } else {
            format!("Lattice · {}", self.label(self.title))
        };
        let mut lines = screen::wrap(&title, width);
        lines.push(String::new());
        lines
    }
    fn body(&self) -> Vec<String> {
        [&self.context[..], &self.notes].concat()
    }
    fn start_prompt(&mut self, message: &str, count: usize, help: &str) -> Result<usize> {
        let body = self.body();
        let result = self.draw_prompt(&body, message, count, help);
        finish_display(&mut self.notes, result)
    }
    fn compose(
        &self,
        body: &[String],
        message: &str,
        count: usize,
        help: &str,
        (width, height): (usize, usize),
    ) -> Page {
        layout(
            self.header(width),
            &screen::wrap(&body.join("\n"), width),
            &screen::wrap(&self.label(M::DetailsShown), width),
            rows(message, width) + rows(help, width),
            count,
            height,
        )
    }
    fn draw_prompt(
        &mut self,
        body: &[String],
        message: &str,
        count: usize,
        help: &str,
    ) -> Result<usize> {
        let mut explained = false;
        loop {
            // A detail page may have outlived a window resize. Recompute the
            // outer page too instead of restoring its previous dimensions.
            let size = self.dimensions()?;
            let page = self.compose(body, message, count, help, size);
            if !page.complete && !explained {
                // Never silently drop long safety explanations or errors.
                self.show_details(M::PageDetails, body)?;
                explained = true;
                continue;
            }
            self.screen.draw(&page.lines).map_err(io_error)?;
            return Ok(page.options);
        }
    }
    /// Read a line until `field` accepts it.
    fn ask(
        &mut self,
        message: &str,
        help: M,
        field: Option<Field>,
        mut line: Line,
    ) -> Result<String> {
        let help = self.label(help);
        let body = self.body();
        self.start_prompt(message, line.options(), &help)?;
        let _typing = screen::Typing::start().map_err(io_error)?;
        let mut accepted = None;
        loop {
            let size = self.screen.size().map_err(io_error)?;
            let page = self.compose(&body, message, line.options(), &help, size);
            let (prompt, caret) = line.rows(message, &help, size.0, page.options);
            self.screen
                .paint(&page.lines, &prompt, caret)
                .map_err(io_error)?;
            if let Some(answer) = accepted {
                return Ok(answer);
            }
            let key = match event::read().map_err(io_error)? {
                Event::Key(key) => key,
                Event::Paste(text) => {
                    if !line.paste(&text) {
                        line.refuse(self.label(M::PasteSingle));
                    }
                    continue;
                }
                _ => continue,
            };
            match line.press(key, page.options) {
                Press::Stay => {}
                Press::Back => return Err(Error::Back),
                Press::Cancel => return Err(Error::Cancelled),
                Press::Submit => {
                    let answer = line.answer();
                    match field.as_ref().map_or(Ok(()), |f| f.validate(&answer)) {
                        Ok(()) => {
                            if let Some(field) = &field {
                                line.accept(&field.answer(&answer));
                            }
                            accepted = Some(answer);
                        }
                        Err(id) => line.refuse(self.label(id)),
                    }
                }
            }
        }
    }
    fn show_details(&mut self, title: M, body: &[String]) -> Result<()> {
        let mut offset = 0;
        loop {
            let (width, height) = self.dimensions()?;
            let lines = screen::wrap(&body.join("\n"), width);
            let mut frame = self.header(width);
            let bound = lines.len().max(1).to_string();
            let caption = self.message(M::PageCounter, &[&self.label(title), &bound, &bound]);
            let fixed =
                frame.len() + rows(&caption, width) + rows(&self.label(M::PageHelp), width) + 6;
            let per_page = height.saturating_sub(fixed).max(1);
            let pages = lines.len().max(1).div_ceil(per_page);
            offset = offset.min(pages - 1);
            frame.extend(lines.iter().skip(offset * per_page).take(per_page).cloned());
            self.screen.draw(&frame).map_err(io_error)?;
            let mut actions = vec![M::Back];
            if offset + 1 < pages {
                actions.push(M::NextPage);
            }
            if offset > 0 {
                actions.push(M::PreviousPage);
            }
            let labels = actions.iter().map(|id| self.label(*id)).collect::<Vec<_>>();
            let message = self.message(
                M::PageCounter,
                &[
                    &self.label(title),
                    &(offset + 1).to_string(),
                    &pages.to_string(),
                ],
            );
            let result = Select::new(&question(&message, width), choices(&labels, width))
                .with_page_size(3)
                .without_filtering()
                .with_help_message(&hints(&self.label(M::PageHelp), width))
                .with_render_config(self.render_config())
                .prompt()
                .map_err(error);
            match result {
                Ok(choice) => match actions[choice.index] {
                    M::NextPage => offset += 1,
                    M::PreviousPage => offset -= 1,
                    _ => return Ok(()),
                },
                Err(Error::Back) => return Ok(()),
                Err(e) => return Err(e),
            }
        }
    }
}
/// A page as far as the question, which inquire puts below it.
struct Page {
    lines: Vec<String>,
    /// How many choices are on the screen at once.
    options: usize,
    /// Whether all of the text is there.
    complete: bool,
}
fn layout(
    header: Vec<String>,
    text: &[String],
    notice: &[String],
    prompt: usize,
    count: usize,
    height: usize,
) -> Page {
    // Inquire ends an answered question with a line feed. One free row keeps
    // that from scrolling the page.
    let fixed = header.len() + prompt + 1;
    let options = count.min(5).min(height.saturating_sub(fixed + 2).max(1));
    let room = height.saturating_sub(fixed + options);
    let complete = text.len() <= room;
    let mut lines = header;
    if complete {
        lines.extend_from_slice(text);
    } else {
        lines.extend_from_slice(&text[..room.saturating_sub(notice.len())]);
        lines.extend(notice.iter().take(room).cloned());
    }
    Page {
        lines,
        options: options.max(1),
        complete,
    }
}
fn question(message: &str, columns: usize) -> String {
    screen::hang(message, columns, "  ")
}
fn hints(help: &str, columns: usize) -> String {
    screen::hang(help, columns, " ")
}
/// How many rows a question or its hints take.
fn rows(text: &str, columns: usize) -> usize {
    screen::hang(text, columns, "").lines().count()
}
// A successful frame write (including flush) acknowledges the pending notes.
// Validation, pagination, write, and flush failures leave them for fallback.
fn finish_display<T>(notes: &mut Vec<String>, result: Result<T>) -> Result<T> {
    if result.is_ok() {
        notes.clear();
    }
    result
}

#[cfg(all(test, unix))]
#[path = "prompts_diagnostics_tests.rs"]
mod diagnostics_tests;

struct Choice {
    index: usize,
    label: String,
    width: usize,
}
impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&screen::clip(&self.label, self.width))
    }
}
fn choices(options: &[String], columns: usize) -> Vec<Choice> {
    options
        .iter()
        .enumerate()
        .map(|(index, label)| Choice {
            index,
            label: label.clone(),
            width: columns.saturating_sub(10),
        })
        .collect()
}
fn score(query: &str, choice: &Choice, _display: &str, _index: usize) -> Option<i64> {
    // Search the complete identifier even when its visible label is shortened.
    choice
        .label
        .to_lowercase()
        .contains(&query.to_lowercase())
        .then_some(0)
}
fn fitting_suggestions(values: &[String], columns: usize) -> (Vec<String>, bool) {
    use unicode_width::UnicodeWidthStr;
    // A suggestion is committed as displayed. Unlike indexed menu choices,
    // truncating these strings would change the actual model ID.
    let fitting: Vec<_> = values
        .iter()
        .filter(|s| s.width() <= columns.saturating_sub(10))
        .cloned()
        .collect();
    let omitted = fitting.len() != values.len();
    (fitting, omitted)
}
fn io_error(error: std::io::Error) -> Error {
    Error::Failed(format!("setup display failed: {error}"))
}
fn error(error: InquireError) -> Error {
    match error {
        InquireError::OperationCanceled => Error::Back,
        InquireError::OperationInterrupted => Error::Cancelled,
        other => Error::Failed(format!("terminal prompt failed: {other}")),
    }
}
impl Questions for Terminal {
    fn page(&mut self, title: M, context: &[String]) {
        self.title = title;
        self.context = context.to_vec();
    }
    fn busy(&mut self, message: M) -> Result<()> {
        let (width, height) = self.dimensions()?;
        let mut lines = self.header(width);
        lines.extend(screen::wrap(&self.context.join("\n"), width));
        lines.extend(screen::wrap(&self.label(message), width));
        if lines.len() >= height {
            lines = self.header(width);
            lines.extend(screen::wrap(&self.label(message), width));
        }
        self.screen.busy(&lines).map_err(io_error)
    }
    fn details(&mut self, title: M, lines: &[String]) -> Result<()> {
        self.show_details(title, lines)
    }
    fn language(&self) -> Language {
        self.language
    }
    fn set_language(&mut self, language: Language) {
        self.language = language;
    }
    fn tell(&mut self, message: &str) {
        self.notes.push(screen::safe(message));
    }
    fn select(&mut self, message: &str, options: &[String]) -> Result<usize> {
        let help = self.label(M::SelectHelp);
        let page_size = self.start_prompt(message, options.len(), &help)?;
        let width = self.dimensions()?.0;
        Ok(
            Select::new(&question(message, width), choices(options, width))
                .with_scorer(&score)
                .with_page_size(page_size)
                .with_help_message(&hints(&help, width))
                .with_render_config(self.render_config())
                .prompt()
                .map_err(error)?
                .index,
        )
    }
    fn multi_select(
        &mut self,
        message: &str,
        options: &[String],
        selected: &[usize],
    ) -> Result<Vec<usize>> {
        let help = self.label(M::MultiHelp);
        let page_size = self.start_prompt(message, options.len(), &help)?;
        let width = self.dimensions()?.0;
        Ok(
            MultiSelect::new(&question(message, width), choices(options, width))
                .with_scorer(&score)
                .with_default(selected)
                .with_page_size(page_size)
                .with_help_message(&hints(&help, width))
                .with_render_config(self.render_config())
                .prompt()
                .map_err(error)?
                .into_iter()
                .map(|choice| choice.index)
                .collect(),
        )
    }
    fn text(&mut self, message: &str, default: &str) -> Result<String> {
        self.ask(message, M::InputHelp, None, Line::text(default, vec![]))
    }
    fn input(
        &mut self,
        message: &str,
        default: &str,
        field: Field,
        suggestions: &[String],
    ) -> Result<String> {
        let (suggestions, omitted) = fitting_suggestions(suggestions, self.dimensions()?.0);
        if omitted {
            self.say(M::LongSuggestions, &[]);
        }
        let help = if matches!(field, Field::Tokens | Field::OutputTokens(_)) {
            M::TokenHelp
        } else {
            M::InputHelp
        };
        self.ask(message, help, Some(field), Line::text(default, suggestions))
            .map(|s| s.trim().to_owned())
    }
    fn secret(&mut self, message: &str) -> Result<String> {
        self.ask(message, M::SecretHelp, Some(Field::Key), Line::secret())
    }
    fn confirm(&mut self, message: &str, default: bool) -> Result<bool> {
        let help = self.label(M::ConfirmHelp);
        self.start_prompt(message, 0, &help)?;
        let yes = self.label(M::Yes);
        let no = self.label(M::No);
        let formatter = |value| if value { yes.clone() } else { no.clone() };
        let width = self.dimensions()?.0;
        let help = hints(&help, width);
        Confirm::new(&question(message, width))
            .with_default(default)
            .with_help_message(&help)
            .with_error_message(&help)
            .with_formatter(&formatter)
            .with_render_config(self.render_config())
            .prompt()
            .map_err(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    #[test]
    fn inline_suggestions_never_wrap_or_commit_truncated_identifiers() {
        let values = vec!["short-model".into(), "x".repeat(200), "模型".repeat(9)];
        let (fitting, omitted) = fitting_suggestions(&values, 40);
        assert!(omitted);
        assert_eq!(fitting, vec!["short-model"]);
        let (wide, omitted) = fitting_suggestions(&values, 240);
        assert!(!omitted);
        assert_eq!(wide, values);
    }

    /// What the review shows for a model that setup knows nothing about.
    fn review(language: Language) -> Vec<String> {
        let label = |id| i18n::text(language, id, &[]);
        let known = [
            "synthetic-model",
            "OpenAI Chat Completions",
            "https://api.example.invalid/v1",
            "synthetic-model",
            &label(M::SetDefault),
        ];
        let limits = ["32k (32,000 tokens)", "4k (4,000 tokens)"];
        vec![
            i18n::text(language, M::CompactSummary, &known),
            label(M::CredentialLocal),
            i18n::text(language, M::LimitsSummary, &limits),
            i18n::text(
                language,
                M::CapabilitiesSummary,
                &[&label(M::Disabled), &label(M::NoRungs)],
            ),
            label(M::UncertainCapabilities),
        ]
    }

    #[test]
    fn a_page_is_complete_exactly_when_everything_on_it_fits() {
        for language in [Language::English, Language::Chinese] {
            let label = |id| i18n::text(language, id, &[]);
            let text = screen::wrap(&review(language).join("\n"), 60);
            let notice = screen::wrap(&label(M::DetailsShown), 60);
            let header = vec![label(M::PageTitle), String::new()];
            let prompt = rows(&label(M::Review), 60) + rows(&label(M::SelectHelp), 60);
            let page = |height| layout(header.clone(), &text, &notice, prompt, 5, height);
            assert!(page(24).complete, "{language:?}");
            // Header, text, question, hints, five choices, and one free row.
            let needed = header.len() + text.len() + prompt + 5 + 1;
            assert!(page(needed).complete, "{language:?}");
            assert_eq!(page(needed).options, 5);
            assert_eq!(page(needed).lines.last(), text.last());
            let short = page(needed - 1);
            assert!(!short.complete, "{language:?}");
            assert_eq!(short.lines.last(), notice.last());
            assert_eq!(short.lines.len() + prompt + short.options + 1, needed - 1);
        }
    }

    #[test]
    fn shortened_labels_keep_the_full_searchable_identifier_and_selection() {
        let labels = vec![
            "other".into(),
            format!("{}TAIL\u{1b}\n", "模型e\u{301}".repeat(30)),
        ];
        let choices = choices(&labels, 40);
        let choice = &choices[1];
        assert!(choice.to_string().width() <= 30);
        assert!(choice.to_string().ends_with('…'));
        assert!(!choice.to_string().contains(['\u{1b}', '\n']));
        assert_eq!(score("tail", choice, &choice.to_string(), 1), Some(0));
        assert_eq!(choice.index, 1);
        assert_eq!(choice.label, labels[1]);
        assert_eq!(screen::clip("e\u{301}中文", 4), "e\u{301}中…");
    }
}
