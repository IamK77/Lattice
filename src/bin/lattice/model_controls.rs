//! Local model controls, never historical state. The coordinator owns key
//! priority; model_actions executes catalog/session effects. This owner only
//! edits the controls.

use super::effort_dial::{dial_home, dial_positions};
use lattice::models::catalog::API_FORMATS;
use lattice::view::{EffortView, ModelForm};

/// Fields of the form that are not plain text. The key takes the last two: the
/// key itself, or the name of a variable that holds it.
pub(super) const FORMAT: usize = 1;
pub(super) const KEY: usize = 4;
pub(super) const KEY_VARIABLE: usize = 5;

#[cfg(test)]
#[path = "model_controls/tests.rs"]
mod tests;

#[derive(Default)]
pub(super) struct ModelControls {
    dial: Option<usize>,
    picker: Option<usize>,
    form: Option<ModelForm>,
    confirm_delete: Option<String>,
}

impl ModelControls {
    pub fn dial(&self) -> Option<usize> {
        self.dial
    }
    pub fn picker(&self) -> Option<usize> {
        self.picker
    }
    pub fn form(&self) -> Option<&ModelForm> {
        self.form.as_ref()
    }
    pub fn deletion(&self) -> Option<&str> {
        self.confirm_delete.as_deref()
    }
    pub fn blocks_paste(&self) -> bool {
        self.dial.is_some() || self.picker.is_some() || self.confirm_delete.is_some()
    }
    pub fn open_dial(&mut self, effort: &EffortView) {
        self.dial = Some(dial_home(effort));
    }
    pub fn close_dial(&mut self) {
        self.dial = None;
    }
    pub fn previous_dial(&mut self) {
        self.dial = self.dial.map(|at| at.saturating_sub(1));
    }
    pub fn next_dial(&mut self) {
        self.dial = self.dial.map(|at| (at + 1).min(dial_positions().len() - 1));
    }
    pub fn take_dial_word(&mut self) -> &'static str {
        let positions = dial_positions();
        positions[self.dial.take().unwrap_or(0).min(positions.len() - 1)]
    }
    #[cfg(test)]
    pub fn seed_picker(&mut self, at: usize) {
        self.picker = Some(at);
    }
    pub fn take_picker(&mut self) -> Option<usize> {
        self.picker.take()
    }
    pub fn close_picker(&mut self) {
        self.picker = None;
    }
    pub fn previous_picker(&mut self) {
        self.picker = self.picker.map(|at| at.saturating_sub(1));
    }
    pub fn next_picker(&mut self, rows: usize) {
        let last = rows.saturating_sub(1);
        self.picker = self.picker.map(|at| (at + 1).min(last));
    }
    pub fn open_form(&mut self) {
        self.form = Some(ModelForm::default());
    }
    pub fn close_form(&mut self) {
        self.form = None;
    }
    pub fn form_problem(&mut self, problem: String) {
        if let Some(form) = self.form.as_mut() {
            form.problem = Some(problem);
        }
    }
    pub fn next_field(&mut self) {
        self.move_field(1);
    }
    pub fn previous_field(&mut self) {
        self.move_field(KEY);
    }
    fn move_field(&mut self, by: usize) {
        if let Some(form) = self.form.as_mut() {
            form.at = (form.at.min(KEY) + by) % (KEY + 1);
            if form.at == KEY && form.names_variable {
                form.at = KEY_VARIABLE;
            }
        }
    }
    /// Whether the field in focus is changed with ← →.
    pub fn has_choice(&self) -> bool {
        self.form
            .as_ref()
            .is_some_and(|form| form.at == FORMAT || form.at >= KEY)
    }
    pub fn choose(&mut self, forward: bool) {
        let Some(form) = self.form.as_mut() else {
            return;
        };
        form.problem = None;
        if form.at == FORMAT {
            let count = API_FORMATS.len();
            // None is chosen at first: a wrong one is only noticed when the
            // model does not answer.
            let now = API_FORMATS
                .iter()
                .position(|(id, _)| *id == form.values[FORMAT]);
            let next = match (now, forward) {
                (Some(now), true) => (now + 1) % count,
                (Some(now), false) => (now + count - 1) % count,
                (None, true) => 0,
                (None, false) => count - 1,
            };
            form.values[FORMAT] = API_FORMATS[next].0.into();
        } else {
            // A key must not turn up in the field that shows what is typed, nor
            // stay behind where nobody sees it.
            form.values[KEY].clear();
            form.values[KEY_VARIABLE].clear();
            form.names_variable = !form.names_variable;
            form.at = if form.names_variable {
                KEY_VARIABLE
            } else {
                KEY
            };
        }
    }
    pub fn backspace(&mut self) {
        if let Some(form) = self.form.as_mut().filter(|form| form.at != FORMAT) {
            form.values[form.at].pop();
        }
    }
    pub fn clear_field(&mut self) {
        if let Some(form) = self.form.as_mut().filter(|form| form.at != FORMAT) {
            form.values[form.at].clear();
            form.problem = None;
        }
    }
    pub fn type_character(&mut self, character: char) {
        if let Some(form) = self.form.as_mut().filter(|form| form.at != FORMAT) {
            form.values[form.at].push(character);
            form.problem = None;
        }
    }
    /// True means the form consumed the paste, including a rejected paste.
    pub fn paste_form(&mut self, text: &str) -> bool {
        let Some(form) = self.form.as_mut() else {
            return false;
        };
        if text.chars().any(char::is_control) {
            form.problem = Some("Paste a single value without control characters".into());
        } else if form.at != FORMAT {
            form.values[form.at].push_str(text);
            form.problem = None;
        }
        true
    }
    pub fn ask_delete(&mut self, id: String) {
        self.confirm_delete = Some(id);
    }
    pub fn take_deletion(&mut self) -> Option<String> {
        self.confirm_delete.take()
    }
    pub fn cancel_deletion(&mut self) {
        self.confirm_delete = None;
    }
}
