//! Frontend controls send decisions; only ledger state confirms their effect.
use super::*;
use ratatui::crossterm::event::KeyEvent;

#[cfg(test)]
#[path = "permission_actions/tests.rs"]
mod tests;

pub(super) fn observe(ui: &mut Ui, render: &RenderEvent, session: &Session) {
    ui.domain
        .authorizations
        .set_scoped(session.supports_operation_authorization());
    let RenderEvent::Appended(event) = render else {
        return;
    };
    if ui.panel.active() == Some(panels::AT_GRANTS)
        && event.event_type == lattice::components::operation_policy::STATE
    {
        let selected = ui.grants.display().selected.clone();
        ui.grants.sync(Some(session));
        if selected != ui.grants.display().selected {
            ui.panel.reset_scroll();
        }
    }
    if !matches!(
        event.event_type.as_str(),
        lattice::components::interface_permissions::STATE
            | core_events::COMPONENT_CRASHED
            | core_events::COMPONENT_REMOVED
            | core_events::ERROR
            | core_events::STREAM_OPENED
            | core_events::STREAM_RESUMED
    ) {
        return;
    }
    // Query the current binding's authority only at state/lifecycle changes,
    // never on a draw or ordinary keystroke, and never infer from replay text.
    match session.permission_enabled() {
        Ok(enabled) => ui.interface_permission = enabled == Some(true),
        Err(error) => {
            ui.interface_permission = false;
            ack(ui, format!("Cannot read interface permission: {error}"));
        }
    }
}

pub(super) fn is_shortcut(key: KeyEvent) -> bool {
    match key.code {
        KeyCode::BackTab => key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT,
        KeyCode::Tab => key.modifiers == KeyModifiers::SHIFT,
        _ => false,
    }
}

/// What had the keyboard when a card opened. The card hides it.
#[derive(Clone, Copy, PartialEq)]
enum Beneath {
    Input,
    ModelForm,
    ExpertForm,
    /// A list or a choice, where letters are commands
    List,
}

fn beneath(ui: &Ui) -> Beneath {
    let panel = ui.panel.active();
    if panel == Some(panels::AT_EXPERTS) && ui.experts.has_form() {
        return Beneath::ExpertForm;
    }
    if ui.controls.form().is_some() {
        return Beneath::ModelForm;
    }
    // The result of /undo closes when somebody types.
    let is_result = panel == Some(panels::AT_UNDO) && ui.undo.has_arrived();
    if (ui.panel.is_visible() && !is_result)
        || ui.controls.blocks_paste()
        || ui.domain.commands.choice().is_some()
    {
        return Beneath::List;
    }
    Beneath::Input
}

fn breaks_line(key: KeyEvent) -> bool {
    let modifiers = KeyModifiers::ALT | KeyModifiers::SHIFT;
    key.code == KeyCode::Enter && key.modifiers.intersects(modifiers)
}

/// The card has the keys that it names, and Shift+Tab. What is typed goes where
/// it went before the card. Returns whether this key was typed.
pub(super) fn typed(ui: &mut Ui, session: Option<&Session>, key: KeyEvent, hit: &Hit) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let letter = matches!(key.code, KeyCode::Char(_) | KeyCode::Backspace);
    let edit = breaks_line(key)
        || matches!(
            key.code,
            KeyCode::Left | KeyCode::Right | KeyCode::Home | KeyCode::End | KeyCode::Delete
        );
    // Shift+Tab goes to the field before, as without the card.
    let field = key.code == KeyCode::Tab || is_shortcut(key);
    let beneath = beneath(ui);
    let is_typed = match (beneath, key.code) {
        (Beneath::Input, KeyCode::Char(letter)) if ctrl => !alt && "aekuw".contains(letter),
        (Beneath::Input, _) => letter || edit,
        (Beneath::ExpertForm, _) => letter || edit || field,
        // The arrows would change a choice there.
        (Beneath::ModelForm, _) => letter || field,
        // Shift+Tab does nothing in a list. Who presses it before the card can
        // be seen does not mean the permission.
        (Beneath::List, _) if is_shortcut(key) && !ui.domain.authorizations.is_settled() => {
            too_soon(ui);
            return true;
        }
        (Beneath::List, _) => letter,
    };
    if !is_typed {
        return false;
    }
    goes_on(ui);
    match beneath {
        Beneath::Input => {
            if ui.panel.is_visible() {
                ui.panel.close();
            }
            draft_keys::handle(
                &mut ui.draft,
                key,
                hit.input_width,
                &ui.domain.skills,
                ui.domain.model.effort(),
            );
        }
        Beneath::ModelForm | Beneath::ExpertForm => {
            if !form_shortcut(ui, key) {
                route_modal(ui, session, key.code);
            }
        }
        Beneath::List => {}
    }
    true
}

/// Something is typed or pasted under a card. Says where it goes, which the card
/// hides, and returns whether anything takes it.
pub(super) fn goes_on(ui: &mut Ui) -> bool {
    ui.domain.authorizations.disturb();
    let (takes, place) = match beneath(ui) {
        Beneath::Input => (true, "What you type goes into your message"),
        Beneath::ExpertForm if ui.experts.is_waiting() => (false, NOWHERE),
        Beneath::ModelForm | Beneath::ExpertForm => (true, "What you type goes on into the form"),
        Beneath::List => (false, NOWHERE),
    };
    ack(ui, format!("{place}. ↑↓ and Enter answer the request"));
    takes
}

const NOWHERE: &str = "Nothing takes what you type now";

/// ↑↓ and Enter were for something else. Held down, they stay that.
pub(super) fn too_soon(ui: &mut Ui) {
    ui.domain.authorizations.disturb();
    ack(ui, "That key came too soon. Wait a second, then choose");
}

/// Enter was for a card that has just gone. What is there again would send,
/// save or confirm something. Returns whether the key was used.
pub(super) fn too_late(ui: &mut Ui, key: KeyEvent) -> bool {
    let is_edit = breaks_line(key) && beneath(ui) == Beneath::Input;
    if key.code != KeyCode::Enter || is_edit || ui.domain.authorizations.is_settled() {
        return false;
    }
    ui.domain.authorizations.disturb();
    ack(
        ui,
        "The request has just gone. Wait a second, then press Enter",
    );
    true
}

pub(super) fn permission(session: Option<&Session>, argument: &str) -> String {
    let Some(session) = session else {
        return "No live session".into();
    };
    match argument {
        "" => match session.permission_enabled() {
            Ok(Some(enabled)) => format!("Interface permission: {}. Applies only to this interface's contributing work; closing it ends permission. Shift+Tab toggles; /permission on or /permission off also work.", if enabled { "ON" } else { "OFF" }),
            Ok(None) => "Interface permission is unavailable or has not been acknowledged yet".into(),
            Err(error) => format!("Cannot read interface permission: {error}"),
        },
        "on" | "off" => match session.set_permission(argument == "on") {
            Ok(()) => String::new(),
            Err(error) => error,
        },
        _ => "usage: /permission [on|off]".into(),
    }
}

pub(super) fn toggle_permission(session: Option<&Session>) -> String {
    let Some(session) = session else {
        return "No live session".into();
    };
    match session.permission_enabled() {
        Ok(Some(enabled)) => permission(Some(session), if enabled { "off" } else { "on" }),
        Ok(None) => "Interface permission is unavailable or has not been acknowledged yet".into(),
        Err(error) => format!("Cannot read interface permission: {error}"),
    }
}

pub(super) fn revoke(session: Option<&Session>, id: &str) -> String {
    if id.is_empty() {
        return "usage: /revoke <grant-id> (see /grants)".into();
    }
    let Some(session) = session else {
        return "No live session".into();
    };
    match session.flow_grants() {
        Err(error) => format!("Cannot read flow grants: {error}"),
        Ok(state) if !state.grants.contains_key(id) => "No such flow grant; see /grants".into(),
        Ok(_) => match session.revoke_grant(id) {
            Ok(()) => "Revocation requested; see /grants for authoritative state".into(),
            Err(error) => error,
        },
    }
}

pub(super) fn answer_selected(ui: &mut Ui, session: Option<&Session>) {
    use lattice::view::AuthorizationChoice as Choice;
    let prompt = match ui.authorization_prompt() {
        Ok(Some(prompt)) => prompt,
        Ok(None) => return,
        Err(error) => {
            ack(ui, error.to_string());
            return;
        }
    };
    if session.is_none() {
        ui.domain.authorizations.answer_oldest();
        return;
    }
    match prompt.selected {
        Choice::Flow | Choice::Permanent => {
            scoped_answer(ui, session, prompt.selected == Choice::Permanent);
            return;
        }
        _ => {}
    }
    let allow = prompt.selected == Choice::Once;
    let result = match session {
        Some(session) if allow && session.supports_operation_authorization() => {
            session.authorize_once(&prompt.request)
        }
        Some(session) => {
            session.authorize(&prompt.request, allow);
            Ok(())
        }
        None => Ok(()),
    };
    match result {
        Ok(()) => {
            ui.domain.authorizations.answer_oldest();
        }
        Err(error) => ack(ui, error),
    }
}

fn scoped_answer(ui: &mut Ui, session: Option<&Session>, permanent: bool) {
    let Some(session) = session else {
        return;
    };
    let Some(id) = ui.domain.authorizations.next().map(str::to_owned) else {
        return;
    };
    let result = (|| -> Result<(), String> {
        let event = session
            .log_reader()
            .get(&id)
            .map_err(|e| e.to_string())?
            .ok_or("Missing authorization question")?;
        if permanent {
            if event.event_type != lattice::components::trust_policy::AUTH_REQUESTED {
                return Err("Permanent trust is available only for admission requests".into());
            }
            session.authorize(&id, true);
            Ok(())
        } else {
            if event.event_type == lattice::components::skill_library::asking::AUTH_REQUESTED {
                return Err("Each skill is asked about, because it is another one".into());
            }
            if event.event_type == lattice::components::operation_policy::AUTH_REQUESTED
                && event.payload["grants"]
                    .as_array()
                    .is_none_or(|grants| grants.is_empty())
            {
                return Err(
                    "This operation requires approval each time; no flow grant is available".into(),
                );
            }
            session.authorize_flow(&id)
        }
    })();
    match result {
        Ok(()) => {
            ui.domain.authorizations.answer_oldest();
        }
        Err(error) => ack(ui, &error),
    }
}
