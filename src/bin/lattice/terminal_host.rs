//! Terminal coordination: the private UI shell, event loop, input priority,
//! navigation and whole-frame layout. Business owners expose narrow inputs;
//! lifecycle and debug drivers share this host without owning its rules.
//! Only the three launch functions are exposed to the process entry.

#[path = "backdrop.rs"]
mod backdrop;
#[path = "backend_error.rs"]
mod backend_error;
#[path = "brand.rs"]
mod brand;
#[path = "effort_dial.rs"]
mod effort_dial;
#[cfg(test)]
use effort_dial::dial_home;
use effort_dial::dial_lines;
#[path = "model_picker.rs"]
mod model_picker;
use model_picker::picker_lines;
#[path = "linked_line.rs"]
mod linked_line;
#[path = "markdown.rs"]
mod markdown;
#[cfg(test)]
use markdown::{clear_render_cache, render_cache_len};
#[path = "text.rs"]
mod text;
#[path = "theme.rs"]
mod theme;
use text::clip;
#[path = "slash_catalog.rs"]
mod slash_catalog;
#[cfg(test)]
use slash_catalog::SLASH;
#[path = "browsing.rs"]
mod browsing;
#[path = "candidates.rs"]
mod candidates;
#[path = "draft.rs"]
mod draft;
#[cfg(test)]
#[path = "draft_keys/entry_tests.rs"]
mod draft_key_tests;
#[path = "draft_keys.rs"]
mod draft_keys;
use candidates::slash_matches;
use draft::Draft;
#[path = "panels.rs"]
mod panels;
use panels::context::picture as context_picture;
#[path = "material.rs"]
mod material;
#[cfg(test)]
use panels::{panel_tabs, PANELS};
use panels::{
    AT_BACKGROUND, AT_COMMANDS, AT_COMPONENTS, AT_CONFIG, AT_CONTEXT, AT_MODELS, AT_USAGE,
};
#[path = "activity.rs"]
mod activity;
#[path = "panel_sources.rs"]
mod panel_sources;
use activity::DONE_SETTLE;
#[cfg(test)]
use activity::{state_phrase, SPINNER, THINK_SPIN};
#[path = "tool_arguments.rs"]
mod tool_arguments;
use theme::{ACCENT, DIM, FG, RULE, USER_BG, WARM};
#[path = "tool_card.rs"]
mod tool_card;

#[path = "accounting.rs"]
mod accounting;
#[cfg(test)]
#[path = "authorization_animation_tests.rs"]
mod authorization_animation_tests;
#[path = "authorization_panel.rs"]
mod authorization_panel;
#[path = "authorizations.rs"]
mod authorizations;
#[path = "cards.rs"]
mod cards;
#[path = "diagnostics.rs"]
mod diagnostics;
#[path = "event_inputs.rs"]
mod event_inputs;
#[path = "grant_controls.rs"]
mod grant_controls;
#[path = "live_output.rs"]
mod live_output;
#[path = "model_state.rs"]
mod model_state;
#[path = "permission_actions.rs"]
mod permission_actions;
#[cfg(test)]
#[path = "permission_actions/entry_tests.rs"]
mod permission_entry_tests;
#[cfg(test)]
#[path = "skill_card_tests.rs"]
mod skill_card_tests;
#[path = "undo_controls.rs"]
mod undo_controls;
use model_state::ModelState;
#[path = "key_help.rs"]
mod key_help;
#[path = "modal_keys.rs"]
mod modal_keys;
#[path = "model_controls.rs"]
mod model_controls;
#[path = "notify.rs"]
mod notify;
use model_controls::ModelControls;
#[path = "background_state.rs"]
mod background_state;
#[path = "domain_state.rs"]
mod domain_state;
#[path = "expert_controls.rs"]
mod expert_controls;
#[cfg(test)]
#[path = "expert_controls/entry_tests.rs"]
mod expert_entry_tests;
#[path = "initialization.rs"]
mod initialization;
#[cfg(test)]
#[path = "modal_keys/entry_tests.rs"]
mod modal_key_tests;
#[path = "recovery.rs"]
mod recovery;
#[path = "running_commands.rs"]
mod running_commands;
#[path = "shutdown.rs"]
mod shutdown;
#[path = "status.rs"]
mod status;
#[path = "turn_summary.rs"]
mod turn_summary;
#[path = "turns.rs"]
mod turns;
#[path = "unseen.rs"]
mod unseen;
use status::Opens;
#[path = "tabs.rs"]
mod tabs;
#[path = "transcript.rs"]
mod transcript;
use transcript::group_key;
#[cfg(test)]
use transcript::{entry_lines, folded_work, transcript_body};

use std::io::Stdout;
use std::time::Duration;

use ratatui::crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
#[cfg(test)]
use ratatui::crossterm::event::{MouseButton, MouseEventKind};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Padding, Paragraph};
use ratatui::Terminal;

use serde_json::{json, Value};

#[cfg(test)]
use lattice::components::trust_policy;
use lattice::core_events;
use lattice::preset::{self, PresetConfig};
use lattice::view::{self, EffortView, Entry, ModelForm, ModelView, ToolStatus, View};
#[cfg(test)]
use lattice::view::{ModelRow, ThinkingCard, ToolCard};
use lattice::wrap;
#[cfg(test)]
use lattice::{Editor, Kernel, KernelOptions};
use lattice::{EventEnvelope, RenderEvent, Session};
use unicode_width::UnicodeWidthStr;

use crate::cli::Resume;
use crate::startup::{self, experts_dir, home, user_files, Trace as StartupTrace};
#[cfg(test)]
#[path = "attachment_actions/entry_tests.rs"]
mod attachment_action_tests;
#[path = "attachment_actions.rs"]
mod attachment_actions;
#[cfg(test)]
#[path = "link_actions/entry_tests.rs"]
mod link_action_tests;
#[path = "link_actions.rs"]
mod link_actions;
#[cfg(test)]
#[path = "model_actions/entry_tests.rs"]
mod model_action_tests;
#[path = "model_actions.rs"]
mod model_actions;
#[path = "model_catalog.rs"]
mod model_catalog;
#[path = "mouse_intent.rs"]
mod mouse_intent;
#[cfg(test)]
#[path = "mouse_intent/entry_tests.rs"]
mod mouse_intent_entry_tests;
#[cfg(test)]
use crate::process_commands;
#[cfg(test)]
use mouse_intent::rect_has;
#[path = "session_build.rs"]
mod session_build;
#[path = "slash_command.rs"]
mod slash_command;
#[cfg(test)]
#[path = "slash_command/entry_tests.rs"]
mod slash_command_entry_tests;
#[path = "submission.rs"]
mod submission;
#[cfg(test)]
#[path = "submission/entry_tests.rs"]
mod submission_entry_tests;
#[cfg(test)]
#[path = "test_support.rs"]
pub(super) mod test_support;

#[path = "debug.rs"]
mod debug;
pub(super) use debug::{run_debug_frame, run_debug_tui};

// ── TUI mode: in-process, ratatui ──────────────────────────────────────────

/// A tick far enough past any animation that everything folded with it reads
/// as history: a "Done" line whose age is zero renders as still working.
/// Used by the debug renderer and by a continued conversation alike.
const SETTLED_TICK: usize = 10_000;

/// The receipt for a compaction that nobody could give a reason for.
const NO_SUMMARY: &str = "Compaction ended without a summary";

#[path = "lifecycle.rs"]
mod lifecycle;
pub(super) use lifecycle::run_tui;

// ── Headless driver: drive the real TUI from a script ──────────────────────

/// The TUI's own state, implementing the neutral [`View`] the renderer reads.
/// Keeping `draw` behind `View` (not this concrete struct) is the render seam:
/// a ledger replay or a per-stream selector could feed the same `draw`.
struct Ui {
    domain: domain_state::Live,
    turn_clock: turn_summary::Clock,
    /// Where the tools are working, for the status bar's `cwd` readout.
    workspace: String,
    /// The person's own files, for the panels that read them.
    files: Option<view::UserFiles>,
    /// The status bar's readouts, in order. Resolved once at startup from the
    /// user's preferences: reading a file to draw a frame would be a file read
    /// twenty times a second.
    bar: Vec<String>,
    entries: Vec<Entry>,
    /// Host-composed display only; never fold another stream's events here.
    background_view: Option<Vec<view::Live>>,
    /// Frontend-local browser launcher results, never model input.
    links: link_actions::LinkOpener,
    navigation: Option<tabs::Navigation>,
    tabs: Vec<view::Tab>,
    replayed_through: u64,
    input_latency: lattice::input_latency::Tracker,
    initial_origin: Option<lattice::contracts::event::StreamRef>,
    /// Persistent dependency lookup and fallible rebuilding stay at the ingress.
    event_facts: Option<view::facts::EventFacts>,
    cards: Option<std::cell::RefCell<cards::Cards>>,
    transcript_cache: std::cell::RefCell<transcript::Cache>,
    interface_permission: bool,
    draft: Draft,
    live_output: live_output::LiveOutput,
    /// Advances every loop tick (~50ms), so the spinner spins even while idle.
    tick: usize,
    browsing: browsing::Browsing,
    /// The acknowledgement of the command just typed, shown beside the input
    /// and cleared by the next keystroke or the next turn. See `View::flash`
    /// for why this is not an entry.
    flash: Option<String>,
    /// Why this conversation is over, once its ledger could not be written.
    ended: Option<String>,
    recovery: Option<Box<recovery::Recovery>>,

    /// A reference mode over the transcript, never a recorded message.
    panel: panels::navigation::PanelNavigation,
    /// What is assembled: (instance, component, runtime, tools, removable).
    /// Read once at launch from the same manifest the kernel was built from.
    parts: Vec<lattice::Assembled>,
    /// Where this stream's attachments are stored. `None` when the stream has
    /// no ledger, and then a picture cannot be attached at all rather than
    /// being attached somewhere nobody will look for it.
    documents: Option<std::path::PathBuf>,
    controls: ModelControls,
    experts: expert_controls::ExpertControls,
    grants: grant_controls::GrantControls,
    undo: undo_controls::UndoControls,
    /// Another conversation is being opened in place of the main one.
    is_leaving: bool,
    /// What was put into the input for the person, who has not typed it
    given: Option<(String, Vec<Value>)>,
}

impl View for Ui {
    fn title(&self) -> &str {
        &self.domain.title
    }
    fn tabs(&self) -> &[view::Tab] {
        &self.tabs
    }
    fn workspace(&self) -> &str {
        &self.workspace
    }
    fn user_files(&self) -> Option<&view::UserFiles> {
        self.files.as_ref()
    }
    fn status_bar(&self) -> &[String] {
        &self.bar
    }
    fn unseen(&self) -> &[String] {
        self.domain.unseen.lines()
    }
    fn hints_closed(&self) -> bool {
        self.draft.hints_closed()
    }
    fn flash(&self) -> Option<&str> {
        self.flash.as_deref()
    }
    fn panel(&self) -> Option<(usize, usize)> {
        self.panel.active()
    }
    fn panel_sel(&self) -> usize {
        self.panel.selected_row()
    }
    fn panel_scroll(&self) -> usize {
        self.panel.scroll_offset()
    }
    fn panel_open(&self) -> bool {
        self.panel.details_expanded()
    }
    fn components(&self) -> Vec<lattice::Assembled> {
        self.parts.clone()
    }
    fn composition(&self) -> lattice::Material {
        self.domain.accounting.parts().clone()
    }
    fn growth(&self) -> (lattice::Material, lattice::Material) {
        self.domain.accounting.growth()
    }
    fn history(&self) -> Vec<u64> {
        self.domain.accounting.history()
    }
    fn history_growth(&self) -> view::peaks::GrowthSummary {
        self.domain.accounting.history_growth()
    }
    fn usage(&self) -> Option<lattice::UsageReport> {
        self.domain.accounting.report()
    }
    fn interface_permission(&self) -> bool {
        self.interface_permission
    }
    fn grant_panel(&self) -> Option<&view::GrantPanel> {
        Some(self.grants.display())
    }
    fn undo_panel(&self) -> Option<&view::UndoPanel> {
        Some(self.undo.display())
    }
    fn pending_auth(&self) -> Option<&str> {
        self.domain.authorizations.next()
    }
    fn authorization_prompt(&self) -> std::io::Result<Option<view::AuthorizationPrompt>> {
        self.domain.authorizations.prompt()
    }
    fn effort(&self) -> EffortView {
        self.domain.model.effort().clone()
    }

    fn dial(&self) -> Option<usize> {
        self.controls.dial()
    }

    fn models(&self) -> ModelView {
        self.domain.model.catalog().clone()
    }
    fn compaction_status(&self) -> Option<&lattice::components::context_gate::CompactionStatus> {
        self.domain.compaction.as_ref()
    }

    fn model_form(&self) -> Option<ModelForm> {
        self.controls.form().cloned()
    }

    fn expert_panel(&self) -> Option<view::expert_panel::Panel> {
        Some(self.experts.display())
    }

    fn confirm_delete(&self) -> Option<String> {
        self.controls.deletion().map(str::to_string)
    }

    fn picker(&self) -> Option<usize> {
        self.controls.picker()
    }

    fn background(&self) -> &[view::Live] {
        self.background_view
            .as_deref()
            .unwrap_or(self.domain.background.rows())
    }

    fn commands(&self) -> &[view::commands::Command] {
        self.domain.commands.waiting()
    }
    fn command_choice(&self) -> Option<&str> {
        self.domain.commands.choice()
    }
    fn now(&self) -> i64 {
        self.domain.commands.now()
    }
    fn skills(&self) -> &[(String, String)] {
        &self.domain.skills
    }
    fn entries(&self) -> &[Entry] {
        &self.entries
    }
    fn entry_count(&self) -> usize {
        self.cards.as_ref().map_or_else(
            || self.domain.unseen.pending.before(self.entries.len()),
            |cards| cards.borrow().len(),
        )
    }
    fn transcript_group(&self, index: usize) -> std::io::Result<view::TranscriptGroup> {
        match &self.cards {
            Some(cards) => cards.borrow_mut().group(index),
            None => self
                .domain
                .unseen
                .pending
                .transcript_group(&self.entries, index),
        }
    }
    fn last_tool_running(&self) -> bool {
        self.cards.as_ref().map_or_else(
            || self.entry_count().checked_sub(1).is_some_and(|index| matches!(self.entries.get(self.domain.unseen.pending.source(index)), Some(Entry::Tool(card)) if card.status == ToolStatus::Running)),
            |cards| cards.borrow().last_tool_running(),
        )
    }
    fn streaming(&self) -> &str {
        self.live_output.reply()
    }
    fn thinking(&self) -> &str {
        self.live_output.thinking()
    }
    fn input(&self) -> std::borrow::Cow<'_, str> {
        self.draft.editor().shown()
    }
    fn cursor(&self) -> usize {
        self.draft.editor().shown_cursor()
    }
    fn busy(&self) -> bool {
        // A question on the table IS the turn still running. Letting a new
        // message start while one is open is what produced a conversation
        // with tool calls nobody ever answered.
        self.domain.turns.busy() || self.domain.authorizations.next().is_some()
    }
    fn waiting(&self) -> bool {
        self.domain.turns.waiting() && !self.busy()
    }
    fn tick(&self) -> usize {
        self.tick
    }
    fn hint_sel(&self) -> usize {
        self.draft.selected()
    }
    fn scroll(&self) -> usize {
        self.browsing.offset()
    }
    fn transcript_position(&self) -> Option<(view::TranscriptPosition, isize)> {
        self.browsing.position()
    }
    fn tool_expanded(&self, call: Option<&str>) -> bool {
        call.is_some_and(|c| self.browsing.is_expanded(c))
    }
    fn done_at(&self) -> Option<usize> {
        self.domain.turns.done_at()
    }
    fn turn_status(&self) -> &str {
        self.domain.turns.status()
    }
    fn turn_summary(&self) -> Option<view::activity::TurnSummary> {
        self.turn_clock.snapshot(
            &self.domain.turn_summary,
            std::time::Instant::now(),
            jiff::Timestamp::now().as_millisecond(),
        )
    }
    fn turn(&self) -> usize {
        self.domain.turns.number()
    }
}

impl Ui {
    /// A read-only view rebuilt from a ledger replay: fold each event for its
    /// transcript AND its turn state, so a replay reflects busy/turn/Done exactly
    /// as the live UI would. `SETTLED_TICK` puts any "Done" past its animation.
    fn replayed(events: &[EventEnvelope]) -> Self {
        let mut ui = Ui {
            domain: domain_state::Live::default(),
            turn_clock: Default::default(),
            workspace: String::new(),
            files: None,
            bar: Vec::new(),
            entries: Vec::new(),
            background_view: None,
            links: link_actions::LinkOpener::default(),
            event_facts: None,
            cards: None,
            transcript_cache: Default::default(),
            interface_permission: false,
            navigation: None,
            tabs: Vec::new(),
            replayed_through: 0,
            input_latency: Default::default(),
            initial_origin: None,
            draft: Draft::new(),
            live_output: live_output::LiveOutput::default(),
            tick: SETTLED_TICK,
            browsing: browsing::Browsing::default(),
            flash: None,
            ended: None,
            recovery: None,
            parts: Vec::new(),
            panel: panels::navigation::PanelNavigation::default(),
            documents: None,
            controls: ModelControls::default(),
            experts: expert_controls::ExpertControls::default(),
            grants: grant_controls::GrantControls::default(),
            undo: undo_controls::UndoControls::default(),
            is_leaving: false,
            given: None,
        };
        ui.replay_history(events);
        // Any "Done" belongs to history, past its animation: `done_at` is set
        // by the fold above to whatever tick it was given, and a line whose
        // age is zero renders as still-working.
        ui.tick = SETTLED_TICK * 2;
        ui
    }

    /// Fold ONE ledger event into everything this view derives from the
    /// ledger. The single place that list lives.
    ///
    /// It was two lists, written out by hand in two places — the live drain
    /// and the replay — and they had drifted: replay folded lines-not-yet-seen
    /// and live did not, live folded model swaps and replay did not. So the
    /// queued-lines display was dead from the day it was written, in the only
    /// path a person ever runs, while its unit test (which called the fold
    /// directly) stayed green and the debug renderer showed it correctly. One
    /// entry point cannot drift from itself.
    /// Keep the list of what is running or armed away from this conversation.
    ///
    /// Every kind announces itself the same way, which is why this needs to
    /// know none of them: the call that starts one is answered with an id, and
    /// each report back carries a `source` of the form `kind:id`. Timers and
    /// watches are the two that do not end by reporting — they end when they
    /// are cancelled — so those are dropped on the cancelling call instead.
    /// Re-read what each expert has written since last time.
    ///
    /// Reading a file rather than being told: an expert runs in its own stream
    /// on its own thread, and the only paths back would be to send progress
    /// into this conversation — which would wake it, and a turn per progress
    /// report is not a price worth paying — or to wait until the end, by which
    /// point the answer is in and nobody needs a progress bar. The record is
    /// already being written; reading it costs nothing anyone else pays for.
    ///
    /// Skipped unless the file grew, so an idle expert costs one `len()`.
    fn refresh_experts(&mut self) {
        let model = self
            .domain
            .model
            .catalog()
            .current()
            .map(|m| m.model.clone())
            .unwrap_or_default();
        self.domain.background.refresh(&model);
    }

    #[cfg(test)]
    fn note_background(&mut self, event: &lattice::EventEnvelope, tick: usize) {
        self.domain.test_note_background(event, tick);
    }

    fn replay_prefix(
        &mut self,
        reader: &lattice::kernel::log::LogReader,
        through: u64,
    ) -> std::io::Result<()> {
        self.recover_prefix(reader, through, None)
    }

    fn replay_history<'a>(&mut self, events: impl IntoIterator<Item = &'a lattice::EventEnvelope>) {
        let mut through = self.replayed_through;
        for event in events {
            self.absorb(event, SETTLED_TICK);
            through = event.seq;
        }
        self.replayed_through = through;
        // Historical elapsed time comes from the ledger, not replay speed.
        self.turn_clock = Default::default();
    }

    fn absorb(&mut self, event: &lattice::EventEnvelope, tick: usize) {
        assert!(
            self.event_facts.is_none(),
            "reader-backed folds must propagate read errors"
        );
        self.absorb_profiled(event, tick, None);
    }

    fn bind_event_facts(
        &mut self,
        reader: &lattice::kernel::log::LogReader,
        through: u64,
    ) -> std::io::Result<()> {
        self.domain.authorizations.bind_reader(reader.clone());
        if self.event_facts.is_none() {
            self.event_facts = Some(view::facts::EventFacts::recover(reader.clone(), through)?);
            self.domain.event_inputs.release();
        }
        Ok(())
    }

    fn bind_cards(
        &mut self,
        reader: &lattice::kernel::log::LogReader,
        through: u64,
    ) -> std::io::Result<()> {
        if self.cards.is_none() {
            self.cards = Some(std::cell::RefCell::new(cards::Cards::recover(
                reader.clone(),
                through,
            )?));
            self.entries = Vec::new();
        }
        Ok(())
    }

    #[cfg(test)]
    fn bind_peaks(&mut self, reader: &lattice::LogReader) -> std::io::Result<()> {
        self.domain.accounting.bind_peaks(reader)
    }

    fn completed_usage(&self, event: &lattice::EventEnvelope) -> Option<lattice::Usage> {
        self.domain.completed_usage(event)
    }

    fn clear_cards(&mut self) {
        self.transcript_cache.get_mut().invalidate();
        if let Some(cards) = &mut self.cards {
            if let Err(error) = cards.get_mut().clear() {
                self.flash = Some(format!("Cannot clear displayed cards: {error}"));
                return;
            }
        }
        self.entries.clear();
        self.domain.unseen.pending.clear_cards();
        self.browsing.forget_position();
    }

    /// Text that has been read must not vanish because no more of it comes.
    fn keep_unfinished_text(&mut self, event: &lattice::EventEnvelope) {
        let (thinking, reply) = self.live_output.take_unfinished();
        if !thinking.is_empty() {
            self.push_local_card(Entry::Thinking(view::ThinkingCard {
                call: event.id.clone(),
                lines: thinking.lines().map(str::to_string).collect(),
            }));
        }
        if !reply.is_empty() {
            self.push_local_card(Entry::Agent(reply));
        }
    }

    fn push_local_card(&mut self, entry: Entry) {
        self.transcript_cache.get_mut().invalidate();
        match &mut self.cards {
            Some(cards) => cards.get_mut().push_local(entry),
            None => self.entries.push(entry),
        }
    }

    fn has_user_card(&self) -> bool {
        self.cards.as_ref().map_or_else(
            || {
                self.entries
                    .iter()
                    .any(|entry| matches!(entry, Entry::User(_)))
            },
            |cards| cards.borrow().has_user(),
        )
    }

    fn try_absorb_profiled(
        &mut self,
        event: &lattice::EventEnvelope,
        tick: usize,
        trace: Option<&mut lattice::memory::Breakdown>,
    ) -> std::io::Result<()> {
        if self.replayed_through > 0 && event.seq <= self.replayed_through {
            return Ok(());
        }
        self.transcript_cache.get_mut().invalidate();
        let reading = match (&self.cards, self.browsing.reading_entry()) {
            (Some(cards), Some(index)) => Some(cards.borrow().source(index)?),
            _ => None,
        };
        // Finish all fallible reads before changing counters, authorization,
        // or cards. Historical dependencies never survive this one fold.
        let mut rebuilt = None;
        if let Some(facts) = self.event_facts.as_mut() {
            let (inputs, reason) = event_inputs::EventInputs::read_live(facts, event)?;
            rebuilt = reason.map(|reason| format!("Rebuilt cached event facts: {reason}"));
            self.domain.event_inputs = inputs;
        }
        let projected = if let Some(recovered) = self.recovery.as_mut() {
            recovered.advance(
                event,
                self.domain.event_inputs.clone(),
                self.event_facts.as_mut().unwrap(),
            )
        } else {
            Ok(())
        };
        let card_change = projected
            .and_then(|()| {
                self.cards
                    .as_mut()
                    .map(|cards| cards.get_mut().advance(event.seq))
                    .transpose()
            })
            .and_then(|change| {
                if self.domain.accounting.has_peaks() {
                    if let Some(usage) = self.completed_usage(event) {
                        self.domain
                            .accounting
                            .record_indexed_peak(self.domain.turns.number() as u64, usage.prompt)?;
                    }
                }
                Ok(change)
            });
        if let Err(error) = card_change {
            self.domain.event_inputs.release();
            return Err(error);
        }
        let was_compacting = self.compacting();
        if let Some(recovered) = self.recovery.as_ref() {
            self.domain.compaction = recovered.compaction_status().cloned();
        }
        self.absorb_profiled(event, tick, trace);
        // It crashed, was missing or ran out of time: the gate, which reports
        // every other end, has no result to report.
        if was_compacting && !self.compacting() && event.event_type == core_events::INTERRUPTED {
            self.flash = Some(NO_SUMMARY.to_string());
        }
        if let (Some(cards), Some(source)) = (&self.cards, reading) {
            self.browsing
                .remap_entry(cards.borrow().display_position(source));
        }
        if let Some((true, _)) = card_change.unwrap() {
            if self.domain.turns.lands_live_text(event) {
                self.live_output.card_landed(view::committed_text(event));
            }
        }
        if self.event_facts.is_some() {
            self.domain.event_inputs.release();
        }
        if let Some(note) = rebuilt {
            self.flash = Some(note);
        }
        Ok(())
    }

    fn replay_prefix_traced(
        &mut self,
        reader: &lattice::kernel::log::LogReader,
        through: u64,
        trace: &mut lattice::memory::Breakdown,
    ) -> std::io::Result<()> {
        self.recover_prefix(reader, through, Some(trace))
    }

    fn recover_prefix(
        &mut self,
        reader: &lattice::LogReader,
        through: u64,
        trace: Option<&mut lattice::memory::Breakdown>,
    ) -> std::io::Result<()> {
        let initial = recovery::Initial::of(self);
        self.bind_event_facts(reader, through)?;
        self.bind_cards(reader, through)?;
        let mut recovered = recovery::Recovery::recover(
            initial,
            reader.clone(),
            self.event_facts.as_mut().unwrap(),
            through,
            trace,
        )?;
        recovered.apply(self)?;
        self.domain.commands.recover(reader, through)?;
        if let Some(reason) = &recovered.cold_reason {
            eprintln!("slow recovery for terminal state: {reason}");
        }
        self.recovery = Some(Box::new(recovered));
        Ok(())
    }

    fn absorb_state(
        &mut self,
        event: &lattice::EventEnvelope,
        tick: usize,
        trace: Option<&mut lattice::memory::Breakdown>,
    ) {
        if self.domain.absorb(event, tick, trace) {
            self.flash = None;
        }
        if let Some(note) = self.domain.commands.take_note() {
            self.flash = Some(note);
        }
        self.turn_clock
            .observe(&self.domain.turn_summary, event, std::time::Instant::now());
        self.note_compaction(event);
    }

    /// Say once what became of a compaction. What still holds afterwards is in
    /// the status bar and the context panel.
    fn note_compaction(&mut self, event: &lattice::EventEnvelope) {
        use lattice::components::context_gate::{DECISION, SUMMARY};
        let failed = || {
            let failure = self.domain.compaction.as_ref()?.failure.as_ref()?;
            let reason = view::error_text(&failure.message);
            Some(format!("Compaction failed: {reason}"))
        };
        let payload = &event.payload;
        let note = match event.event_type.as_str() {
            // How that compaction ended was said when it did.
            DECISION if payload["late"] == true => None,
            DECISION if payload["action"] == "compact_skipped" => event.reason.clone(),
            DECISION if payload["action"] == "suspend" => failed(),
            core_events::INTERRUPTED if payload["by"] == "context" => {
                match payload["cause"].as_str() {
                    None => None,
                    Some("failed") => failed(),
                    Some("too_few") => Some("Too few older messages to compact".to_string()),
                    Some(_) => Some(NO_SUMMARY.to_string()),
                }
            }
            // A turn that is running, or waits for results, goes on by itself.
            SUMMARY if self.domain.turns.busy() => None,
            SUMMARY if self.domain.turns.waiting() => Some("Compacted".to_string()),
            SUMMARY => Some("Compacted. Send a message to continue.".to_string()),
            _ => None,
        };
        if note.is_some() {
            self.flash = note;
        }
    }

    fn absorb_profiled(
        &mut self,
        event: &lattice::EventEnvelope,
        tick: usize,
        mut trace: Option<&mut lattice::memory::Breakdown>,
    ) {
        use lattice::memory::Stage;
        macro_rules! measure {
            ($stage:expr, $body:expr) => {
                if let Some(trace) = trace.as_deref_mut() {
                    trace.measure($stage, event.seq, || $body)
                } else {
                    $body
                }
            };
        }
        // Startup subscribes before taking its history snapshot. Events in
        // that overlap must not be counted twice when the live queue drains.
        if self.replayed_through > 0 && event.seq <= self.replayed_through {
            return;
        }
        self.transcript_cache.get_mut().invalidate();
        let reading = self
            .cards
            .is_none()
            .then(|| self.browsing.reading_entry())
            .flatten()
            .map(|index| self.domain.unseen.pending.source(index));
        self.absorb_state(event, tick, trace.as_deref_mut());
        if self.cards.is_none() {
            let start = self.entries.len();
            let handled = measure!(Stage::Cards, view::ingest(&mut self.entries, event));
            self.domain
                .unseen
                .pending
                .cards(&event.id, start..self.entries.len());
            if handled && self.domain.turns.lands_live_text(event) {
                self.live_output.card_landed(view::committed_text(event));
            }
        }
        if let Some(source) = reading {
            self.browsing
                .remap_entry(self.domain.unseen.pending.before(source));
        }
        if self.domain.turns.fails(event) {
            // The error comes with the reply, and belongs below what it cut
            // off. Some adapters record that text, and then the reply has it.
            self.live_output.card_landed(view::committed_text(event));
            if event.payload["text"].as_str().is_none_or(str::is_empty) {
                let thinking = core_events::reasoning_text(&event.payload);
                self.live_output.drop_recorded_thinking(&thinking);
                self.keep_unfinished_text(event);
            }
        }
        if self.domain.turns.ended() && self.domain.turns.interrupted() {
            self.keep_unfinished_text(event);
        }
        if event.event_type != core_events::TURN_COMPLETED || self.domain.turns.ended() {
            self.live_output.round_event(&event.event_type);
        }
    }

    #[cfg(test)]
    fn note_authorization(&mut self, event: &lattice::EventEnvelope) {
        self.domain.authorizations.observe(event);
    }

    #[cfg(test)]
    fn note_model_swap(&mut self, event: &lattice::EventEnvelope) {
        self.domain.test_note_model_swap(event);
    }

    #[cfg(test)]
    fn note_usage(&mut self, event: &lattice::EventEnvelope) {
        self.domain.test_note_usage(event);
    }

    #[cfg(test)]
    fn note_turn_boundary(&mut self, event: &lattice::EventEnvelope, tick: usize) {
        if self.domain.test_note_turn_boundary(event, tick) {
            self.flash = None;
        }
    }
}

/// Coordinate only the returned display effects, not the model operation.
fn run_model_action(ui: &mut Ui, session: Option<&Session>, action: model_actions::Action<'_>) {
    match model_actions::execute(
        action,
        &mut ui.domain.model,
        &mut ui.controls,
        &mut ui.panel,
        session,
    ) {
        model_actions::Outcome::Quiet => {}
        model_actions::Outcome::Message(text) => ack(ui, text),
        model_actions::Outcome::ModelRequested => ui.domain.turns.optimistic_activity(),
    }
}

#[cfg(test)]
fn commit_dial(ui: &mut Ui, session: Option<&Session>) {
    run_model_action(ui, session, model_actions::Action::CommitDial);
}

/// Compact JSON byte length without allocating an encoded copy of strings
/// or containers. Numbers still use serde_json's formatter, not a competing
/// floating-point representation. This counts bytes, never tokens.
#[cfg(test)]
fn json_bytes(value: &Value) -> u64 {
    lattice::view::facts::json_bytes(value)
}

#[cfg(test)]
fn started_live(tool: &str, args: &Value, result: &Value, tick: usize) -> Option<view::Live> {
    background_state::started(tool, args, result).map(|row| row.display(tick))
}

fn usage_by_day(view: &dyn View) -> std::collections::BTreeMap<String, lattice::ledgers::Day> {
    view.user_files()
        .map(|files| lattice::ledgers::usage_by_day(&files.home))
        .unwrap_or_default()
}

fn panel_rows(at: (usize, usize), view: &dyn View, width: usize) -> Vec<(String, String)> {
    match at {
        AT_BACKGROUND => panels::background::rows(view, width),
        AT_COMMANDS => panels::reference::commands(),
        (0, 1) => panels::reference::keys(),
        AT_CONFIG => {
            let sources = panel_sources::ConfigSources::read(view.user_files());
            panels::config::rows(view, &sources)
        }
        AT_MODELS => {
            // Preserve the existing read boundary: only an empty list without
            // an active form needs the catalog path.
            let path = if view.model_form().is_none() && view.models().rows.is_empty() {
                view.user_files()
                    .and_then(|files| files.catalog.as_ref())
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "~/.lattice/models.json".to_string())
            } else {
                String::new()
            };
            panels::models::rows(view, width, &path)
        }
        AT_COMPONENTS => panels::components::rows(view, width),
        AT_USAGE => panels::usage::rows(&usage_by_day(view)),
        AT_CONTEXT => panels::context::rows(view),
        _ => panels::reference::session(view),
    }
}

/// Why nothing can go back at the moment.
fn not_now(ui: &Ui) -> Option<&'static str> {
    match ui.is_leaving {
        true => Some(OPENING),
        false => tabs::occupied(ui),
    }
}

const OPENING: &str = "another conversation is opening";

/// Prepare panel contents at their existing read boundaries, then compose.
fn panel_lines(at: (usize, usize), view: &dyn View, width: usize) -> Vec<Line<'static>> {
    if at == AT_BACKGROUND {
        return panels::background::lines(view, width);
    }
    if at == panels::AT_EXPERTS {
        return panels::experts::lines(view, width);
    }
    if at == panels::AT_GRANTS {
        return panels::grants::lines(view, width);
    }
    if at == panels::AT_UNDO {
        return panels::undo::lines(view, width);
    }
    let picture = match at {
        AT_CONTEXT => {
            let mut top = panels::context::summary(view, width);
            top.extend(context_picture(view, width));
            top
        }
        // Keep the calendar read separate and before the totals read.
        AT_USAGE => panels::usage::calendar(&usage_by_day(view), width),
        _ => Vec::new(),
    };
    let rows = panel_rows(at, view, width);
    panels::compose::lines(at, width, picture, rows)
}

fn attachments(ui: &mut Ui) -> attachment_actions::Attachments<'_> {
    attachment_actions::Attachments {
        draft: &mut ui.draft,
        catalog: ui.domain.model.catalog(),
        documents: ui.documents.as_deref(),
    }
}

/// Live and headless paste share modal routing before any attachment action.
fn absorb_paste(ui: &mut Ui, text: &str) {
    if ui.pending_auth().is_some() && !permission_actions::goes_on(ui) {
        return;
    }
    if ui.panel.active() == Some(panels::AT_EXPERTS) {
        ui.experts.paste(text);
        return;
    }
    if ui.controls.paste_form(text) {
        return;
    }
    if ui.panel.active() == Some(panels::AT_UNDO) && ui.undo.has_arrived() {
        ui.panel.close();
    }
    if ui.panel.is_visible() || ui.controls.blocks_paste() {
        return;
    }
    if let Some(message) = attachments(ui).paste(text) {
        ack(ui, message);
    }
}

fn attach_from_clipboard(ui: &mut Ui) {
    if let Some(message) = attachments(ui).clipboard() {
        ack(ui, message);
    }
}

#[cfg(test)]
fn attach_image(ui: &mut Ui, at: &std::path::Path, media: &'static str) {
    if let Some(message) = attachments(ui).image(at, media) {
        ack(ui, message);
    }
}

#[cfg(test)]
fn attach_bytes(ui: &mut Ui, bytes: &[u8], ext: &str, media: &str, label: &str) {
    if let Some(message) = attachments(ui).bytes(bytes, ext, media, label) {
        ack(ui, message);
    }
}

/// Acknowledge a command beside the input box, where the person is looking,
/// instead of appending it to the conversation. See `View::flash`.
fn ack(ui: &mut Ui, text: impl Into<String>) {
    ui.flash = Some(text.into()).filter(|text| !text.is_empty());
}

fn open_link(ui: &mut Ui, url: &str) {
    match link_actions::prepare(url) {
        Ok((message, command)) => {
            ack(ui, message);
            ui.links.launch(command);
        }
        Err(message) => ack(ui, message),
    }
}

fn drain_link_open_results(ui: &mut Ui) -> bool {
    let failures = ui.links.drain();
    let changed = !failures.is_empty();
    for error in failures {
        ack(ui, error);
    }
    changed
}

/// Run a slash command by name, mutating the view. Returns true if the app
/// should quit. The core never sees any of this — slash is frontend-local.
fn run_slash(ui: &mut Ui, line: &str, session: Option<&Session>) -> bool {
    use slash_command::Intent;
    match slash_command::parse(line) {
        Intent::Exit => return true,
        Intent::Open(text) => ui.navigation = Some(tabs::Navigation::Open(text.to_string())),
        Intent::Next => ui.navigation = Some(tabs::Navigation::Next),
        Intent::Select(index) => ui.navigation = Some(tabs::Navigation::Select(index)),
        Intent::Parent => ui.navigation = Some(tabs::Navigation::Parent),
        Intent::Clear => {
            ui.clear_cards();
            ui.browsing.pin();
        }
        Intent::Panel(target) => {
            ui.panel.show(target);
            if target == panels::AT_EXPERTS {
                ui.experts.refresh();
                ui.experts.flush(session);
            }
        }
        Intent::Effort(rest) => {
            run_model_action(ui, session, model_actions::Action::Effort(rest));
        }
        Intent::Model(rest) => run_model_action(ui, session, model_actions::Action::Model(rest)),
        Intent::Permission(rest) => ack(ui, permission_actions::permission(session, rest)),
        Intent::Notify(rest) => {
            let preferences = ui.files.as_ref().and_then(|f| f.preferences.as_deref());
            let answer = notify::command(rest, preferences);
            ack(ui, answer);
        }
        Intent::Grants => {
            ui.grants.refresh(session);
            ui.panel.show(panels::AT_GRANTS);
            ui.panel.reset_scroll();
            ui.flash = None;
        }
        Intent::Undo => match (session, not_now(ui)) {
            (None, _) => ack(ui, "no session to undo anything in"),
            (_, Some(why)) => ack(ui, format!("Cannot undo in this conversation now: {why}")),
            (Some(session), None) => {
                let is_main = ui.tabs.first().is_none_or(|main| main.current);
                ui.undo.open(session.log_reader(), is_main);
                ui.panel.show(panels::AT_UNDO);
                ui.panel.reset_scroll();
                ui.flash = None;
            }
        },
        Intent::Revoke(id) => ack(ui, permission_actions::revoke(session, id)),
        Intent::Compact => match session {
            Some(session) => {
                session.request_compaction();
            }
            None => ack(ui, "no session to compact"),
        },
        // Rewiring belongs to the thread owning the kernel; its answer arrives
        // as an ordinary ledger event.
        Intent::Uninstall(instance) => {
            if let Some(session) = session {
                session.uninstall(instance);
                ui.domain.turns.optimistic_activity();
            }
        }
        Intent::Notice(message) => ack(ui, message),
    }
    false
}

fn tui_loop(
    term: &mut Terminal<ratatui::backend::CrosstermBackend<Stdout>>,
    input: &mut backdrop::Input,
    session: Session,
    mut startup: Option<StartupTrace>,
    initial: initialization::Main,
    diagnostics: &mut diagnostics::Capture,
) -> (
    std::thread::Result<std::io::Result<()>>,
    tabs::Shutdown,
    shutdown::Trace,
) {
    let ledger = initial.main_ledger.clone();
    let (mut ui, tab_config, main_ledger) = match initial.install(&session, &mut startup) {
        Ok(initial) => initial,
        Err(error) => {
            return (
                Ok(Err(error)),
                tabs::Shutdown::of_main(session, ledger),
                shutdown::Trace::start(),
            )
        }
    };

    // draw reports the transcript geometry so clicks and scrolling map to
    // exactly what's on screen. Kept across iterations because a skipped frame
    // leaves the previous geometry standing — which is correct, since the
    // screen it described is still the screen.
    let mut hit = Hit::default();
    let mut redraw = true;
    let mut light = false;
    let mut cost = RenderCost::default();
    let mut settled_at = ui.domain.turns.done_at();
    let mut shown_second = activity::clock_second(&ui);
    let mut shown_card = None;
    let mut tabs = tabs::Tabs::interactive(session, tab_config, &main_ledger, &mut ui, true);
    let way = notify::Way::of(|name| std::env::var(name).ok());
    let mut watch = notify::Watch::new(way, std::time::Instant::now());

    // After a panic the terminal must not wait for the conversations to end,
    // which it would if they were dropped on the way out of here.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        input.settle()?;
        loop {
            ui.tick = ui.tick.wrapping_add(1);

            // Twice a second, and only while something is writing: this touches
            // the filesystem, and an expert's record does not change fast enough
            // to be worth reading at frame rate.
            if ui.tick.is_multiple_of(10)
                && ui
                    .domain
                    .background
                    .rows()
                    .iter()
                    .any(|l| l.ledger.is_some())
            {
                ui.refresh_experts();
                redraw = true;
            }

            redraw |= drain_link_open_results(&mut ui);
            let arrivals = tabs.arrivals();
            let folded = tabs.drain(&mut ui)?;
            if tabs.arrivals() != arrivals {
                // What was drawn so far belongs to the conversation before.
                cost = RenderCost::default();
                settled_at = ui.domain.turns.done_at();
                hit = Hit::default();
            }
            notify::call(
                &mut watch,
                tabs.standings(&ui),
                std::time::Instant::now(),
                ui.files.as_ref().and_then(|f| f.preferences.as_deref()),
                &ui.workspace,
                term.backend_mut(),
            )?;
            if let Some(notice) = diagnostics.notice()? {
                ui.flash = Some(notice);
                redraw = true;
            }
            let session = tabs.session();

            // Only draw when the visible frame can differ. Transcript layout
            // is cached separately from the input and animation glyphs, so a
            // keystroke does not rematerialize a long unchanged work group.
            let second = activity::clock_second(&ui);
            redraw |= second != shown_second;
            shown_second = second;
            // The terminal may say only now that it is light.
            let was_light = std::mem::replace(&mut light, input.backdrop(term.backend_mut())?);
            redraw |= light != was_light;
            if folded || redraw || animating(&ui) {
                redraw = false;
                hit = initialization::draw_observed(
                    term,
                    &mut ui,
                    light,
                    session,
                    &mut startup,
                    &mut cost,
                )?;
                ui.domain.authorizations.drawn(&mut shown_card);
            } else {
                cost.skipped += 1;
            }

            // A turn just landed: report what drawing it cost, and start counting
            // the next one. `done_at` is stamped once, when the turn ends, so its
            // changing IS the boundary — no second place to keep in step.
            if ui.domain.turns.done_at().is_some() && ui.domain.turns.done_at() != settled_at {
                settled_at = ui.domain.turns.done_at();
                session.note_render_cost(cost.take(ui.entry_count()));
            }

            // Asked before the wait, which would find no rest while the mouse
            // moves. The answer may come late, with keys pressed since.
            let asked = std::time::Instant::now();
            let mut event = input.next(Duration::ZERO)?;
            if event.is_none() {
                ui.domain.authorizations.quiet(asked);
                event = input.next(Duration::from_millis(50))?;
            }
            let Some(event) = event else {
                continue;
            };
            // Anything the person did can change what is on screen. Rather than
            // work out which keys cannot, draw on all of them: a missed frame is a
            // frozen terminal, a spare one costs a few milliseconds.
            redraw = true;
            watch.event(&event, std::time::Instant::now());
            match event {
                // Bracketed paste arrives whole — insert it verbatim (may be multi-line).
                Event::Paste(text) => {
                    ui.flash = None;
                    // A terminal delivers a DRAGGED file as a pasted path — that is
                    // the only channel it has — so drag support belongs here.
                    absorb_paste(&mut ui, &text);
                    ui.draft.reset_selection();
                }
                Event::Mouse(m) => on_mouse(&mut ui, m, &hit),
                // on_key does the editing (its side effect) and returns true only
                // when it's time to quit.
                Event::Key(key) if on_key(&mut ui, Some(session), key, &hit) => return Ok(()),
                _ => {}
            }
            if let Some(navigation) = ui.navigation.take() {
                session.note_render_cost(cost.take(ui.entry_count()));
                tabs.navigate(&mut ui, navigation);
                settled_at = ui.domain.turns.done_at();
                hit = Hit::default();
                redraw = true;
            }
        }
    }));
    let trace = shutdown::Trace::start();
    (result, tabs.release_sessions(), trace)
}

/// Fold everything the kernel has produced since the last look into the view.
/// Lives apart from the event loop so the headless driver (`debug-tui`) folds
/// through THIS code rather than a copy of it — a debugging harness that
/// reimplements what it is meant to inspect proves nothing.
/// Returns whether anything arrived — the caller redraws only when it did.
fn drain_render(ui: &mut Ui, session: &Session) -> std::io::Result<bool> {
    let mut folded = ui.undo.poll();
    while let Some(render) = session.poll_render() {
        permission_actions::observe(ui, &render, session);
        fold_render(ui, render)?;
        ui.experts.flush(Some(session));
        folded = true;
    }
    Ok(folded)
}

/// The program ends with its main conversation, and says why once the terminal
/// is restored. A side conversation that ended only shows its reason.
fn main_ended(main: &Ui) -> std::io::Result<()> {
    main.ended
        .as_ref()
        .map_or(Ok(()), |reason| Err(std::io::Error::other(reason.clone())))
}

/// Is anything on screen moving right now?
///
/// The frame is skipped when nothing changed, so every animation has to be
/// named here or it freezes mid-motion: the braille spinner and the sweep
/// crossing the phrase while a turn runs, and the "Done" line settling for a
/// moment after it ends.
fn animating(ui: &Ui) -> bool {
    // Match the rendered busy state: unanswered authorization still animates
    // even when the runtime has no work it can execute until the user answers.
    ui.busy()
        || ui.compacting()
        || matches!(ui.domain.turns.done_at(), Some(at) if ui.tick.wrapping_sub(at) <= DONE_SETTLE)
}

/// What drawing cost over one turn, tallied frame by frame.
///
/// Kept as a running total and reported once, because a frame is not a
/// completed state in the sense the ledger means — and twenty entries a second
/// would bury the very record they are meant to make readable.
#[derive(Default)]
struct RenderCost {
    frames: usize,
    skipped: usize,
    total: Duration,
    worst: Duration,
}

impl RenderCost {
    fn frame(&mut self, took: Duration) {
        self.frames += 1;
        self.total += took;
        self.worst = self.worst.max(took);
    }

    /// Read the tally out and start the next one.
    fn take(&mut self, entries: usize) -> lattice::RenderCostNote {
        let ms = |d: Duration| (d.as_secs_f64() * 10_000.0).round() / 10.0;
        let done = lattice::RenderCostNote {
            frames: self.frames,
            skipped: self.skipped,
            total_ms: ms(self.total),
            worst_ms: ms(self.worst),
            entries,
            memory: Some(lattice::memory::Snapshot::capture()),
            history: serde_json::Value::Null,
        };
        *self = Self::default();
        done
    }
}

/// Fold ONE render event into the view. Separate from the drain so that a
/// caller which waits for a specific event (rather than taking whatever has
/// arrived) folds through the same code instead of a copy of it.
fn fold_render(ui: &mut Ui, render: RenderEvent) -> std::io::Result<()> {
    ui.transcript_cache.get_mut().invalidate_page();
    match render {
        // Turn boundaries ride in the event stream, so ANY turn source — a
        // user message OR a background/timer wake — lights the line. Every
        // ledger-derived piece of this view is folded in one place; see
        // `Ui::absorb`.
        RenderEvent::InputObserved {
            event,
            pid,
            clock_ns,
        } => {
            ui.input_latency
                .notified(event, pid, clock_ns, lattice::input_latency::clock_ns());
        }
        RenderEvent::Appended(event) => {
            let was_working = ui.undo.is_working();
            ui.experts.observe(&event);
            ui.undo.observe(&event);
            // Either says that the component is gone, by itself or not
            let gone = match event.event_type.as_str() {
                core_events::COMPONENT_CRASHED => &event.payload["component"],
                core_events::ERROR if event.payload["code"] == "core.component_failed" => {
                    &event.payload["detail"]["component"]
                }
                _ => &Value::Null,
            };
            let is_undo = |part: &lattice::Assembled| {
                part.1 == lattice::components::file_undo::NAME && *gone == part.0
            };
            if ui.parts.iter().any(is_undo) {
                ui.undo
                    .give_up("the component that does it has stopped, until Lattice starts again");
            }
            // The page closes with the yes, if the conversation goes on elsewhere
            let is_seen = ui.panel.active() == Some(panels::AT_UNDO);
            if was_working && !ui.undo.is_working() && !is_seen {
                if let Some(trouble) = ui.undo.trouble() {
                    ui.push_local_card(Entry::Error(trouble.clone()));
                    ui.flash = Some(trouble);
                }
            }
            ui.try_absorb_profiled(&event, ui.tick, None)?;
            if event.event_type == core_events::USER_MESSAGE && event.causes.is_empty() {
                ui.input_latency
                    .absorbed(&event.id, lattice::input_latency::clock_ns());
            }
        }
        RenderEvent::Notice { source, payload } if source == "assembly" => {
            type Row = (String, String, String, String, bool, Vec<String>);
            match serde_json::from_value::<Vec<Row>>(payload["parts"].clone()) {
                Ok(rows) => {
                    ui.parts = rows
                        .into_iter()
                        .map(|(name, component, runtime, tools, removable, wires)| {
                            let runtime = match runtime.as_str() {
                                "in-process" => "in-process",
                                "subprocess" => "subprocess",
                                _ => "?",
                            };
                            (name, component, runtime, tools, removable, wires)
                        })
                        .collect()
                }
                Err(error) => ui.flash = Some(format!("Invalid assembly snapshot: {error}")),
            }
        }
        RenderEvent::Notice { source: _, payload } => {
            ui.domain.turn_summary.notice(&payload);
            if let Some(note) = ui.live_output.notice(&payload) {
                // A runtime receipt belongs beside the input, not in the ledger.
                ui.flash = Some(note.to_string());
            }
        }
        RenderEvent::Quiescent => ui.domain.turns.quiescent(ui.tick),
        RenderEvent::StartupFailed(msg) => ui.push_local_card(Entry::Error(msg)),
        RenderEvent::LedgerFailed(msg) => {
            ui.push_local_card(Entry::Error(format!("{msg}. This conversation has ended.")));
            ui.domain.turns.abandon();
            ui.domain.commands.abandon();
            ui.domain.compaction = None;
            ui.domain.authorizations.restore(Vec::new());
            ui.undo.give_up("this conversation has ended");
            ui.ended = Some(msg);
        }
    }
    Ok(())
}

/// Ctrl+U clears a field of a form, as in setup. Any other letter with Ctrl does
/// nothing there: typed into a masked key, nobody would notice it.
fn form_shortcut(ui: &mut Ui, key: ratatui::crossterm::event::KeyEvent) -> bool {
    let KeyCode::Char(letter) = key.code else {
        return false;
    };
    // AltGr arrives as Ctrl and Alt together and does type a character.
    if !key.modifiers.contains(KeyModifiers::CONTROL) || key.modifiers.contains(KeyModifiers::ALT) {
        return false;
    }
    let experts = ui.panel.active() == Some(panels::AT_EXPERTS) && ui.experts.has_form();
    if !experts && ui.controls.form().is_none() {
        return false;
    }
    // Nothing is cleared where nobody sees it: another tab can be in front.
    match ui.panel.active() {
        _ if letter != 'u' => {}
        Some(panels::AT_EXPERTS) if experts => ui.experts.clear_field(),
        Some(AT_MODELS) => ui.controls.clear_field(),
        _ => {}
    }
    true
}

fn route_modal(ui: &mut Ui, session: Option<&Session>, key: KeyCode) -> bool {
    if ui.panel.active() == Some(panels::AT_GRANTS) && ui.grants.key(key, session) {
        if matches!(
            key,
            KeyCode::Up | KeyCode::Down | KeyCode::Enter | KeyCode::Esc | KeyCode::Char('d' | 'r')
        ) {
            ui.panel.reset_scroll();
        }
        return true;
    }
    if ui.panel.active() == Some(panels::AT_UNDO) {
        let occupied = not_now(ui);
        match ui.undo.key(key, session, occupied) {
            undo_controls::Outcome::Unhandled => {}
            undo_controls::Outcome::Consumed => {
                ui.panel.reset_scroll();
                return true;
            }
            undo_controls::Outcome::Navigate(navigation) => {
                ui.navigation = Some(navigation);
                return true;
            }
        }
    }
    if ui.panel.active() == Some(panels::AT_EXPERTS) && ui.experts.key(key) {
        ui.experts.flush(session);
        return true;
    }
    match modal_keys::handle(
        &mut ui.controls,
        &mut ui.panel,
        key,
        ui.domain.model.catalog().rows.len(),
        ui.parts.len(),
    ) {
        modal_keys::Outcome::Unhandled => return false,
        modal_keys::Outcome::Consumed => {}
        modal_keys::Outcome::Model(action) => run_model_action(ui, session, action),
        modal_keys::Outcome::Uninstall(selected) => match ui.components().get(selected) {
            Some((instance, _, _, _, true, _)) => {
                let name = instance.clone();
                if let Some(session) = session {
                    session.uninstall(&name);
                }
                ui.panel.dismiss_preserving_details();
                ui.domain.turns.optimistic_activity();
                ack(ui, format!("removing {name}"));
            }
            Some((instance, _, _, _, false, _)) => ack(
                ui,
                format!("{instance} is part of the base assembly — it cannot be removed"),
            ),
            None => {}
        },
    }
    if ui.panel.active() == Some(panels::AT_EXPERTS) {
        ui.experts.ensure_loaded();
        ui.experts.flush(session);
    }
    true
}

/// Handle one key press, mutating `ui`. Returns true when the app should quit.
fn on_key(
    ui: &mut Ui,
    // OPTIONAL, the way `run_slash` already took it: without it the whole key
    // path could only be exercised by running a real kernel, so none of it was
    // covered. Every use inside was already wrapped in `Some(..)`.
    session: Option<&Session>,
    key: ratatui::crossterm::event::KeyEvent,
    hit: &Hit,
) -> bool {
    if key.kind != KeyEventKind::Press {
        return false;
    }
    // Normalize terminal encodings before modal routing drops modifiers.
    let key = if key.code == KeyCode::Tab && key.modifiers == KeyModifiers::SHIFT {
        ratatui::crossterm::event::KeyEvent {
            code: KeyCode::BackTab,
            ..key
        }
    } else {
        key
    };
    // The last command's receipt goes as soon as you touch a key — it answered
    // the previous keystroke, and by now you have moved on. Cleared HERE and
    // not in the event loop so a test can drive it; and cleared BEFORE the key
    // is handled, so a command that leaves a receipt still leaves one.
    ui.flash = None;
    ui.draft.settle_hints();
    if ui.pending_auth().is_some() {
        // Authorization owns the keyboard, but for what is being typed.
        // Details scroll inside the transient panel, not in the transcript.
        ui.domain.commands.forget_closed_list();
        if permission_actions::typed(ui, session, key, hit) {
            return false;
        }
        if permission_actions::is_shortcut(key) {
            ack(ui, permission_actions::toggle_permission(session));
            return false;
        }
        if key.modifiers.is_empty() {
            match key.code {
                KeyCode::Up | KeyCode::Down | KeyCode::Enter
                    if !ui.domain.authorizations.is_settled() =>
                {
                    permission_actions::too_soon(ui);
                }
                KeyCode::Up | KeyCode::Down => {
                    let delta = if key.code == KeyCode::Up { -1 } else { 1 };
                    if let Err(error) = ui.domain.authorizations.move_selection(delta) {
                        ack(ui, error.to_string());
                    }
                }
                KeyCode::Enter | KeyCode::Esc => {
                    if key.code == KeyCode::Esc {
                        ui.domain.authorizations.select_refuse();
                    }
                    permission_actions::answer_selected(ui, session);
                }
                KeyCode::PageUp | KeyCode::PageDown => match ui.authorization_prompt() {
                    Ok(Some(prompt)) => {
                        let (width, height) = hit.authorization_size;
                        let line = authorization_panel::scroll(
                            &prompt,
                            width,
                            height,
                            key.code == KeyCode::PageDown,
                        );
                        ui.domain.authorizations.scroll_to(line);
                    }
                    Err(error) => ack(ui, error.to_string()),
                    Ok(None) => {}
                },
                _ => {}
            }
        }
        return false;
    }
    if permission_actions::too_late(ui, key) || running_commands::key(ui, session, key) {
        return false;
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    // A newline can be inserted while the slash menu is closed; the menu is only
    // open when the input is a partial slash, so this never conflicts.
    let newline = key
        .modifiers
        .intersects(KeyModifiers::ALT | KeyModifiers::SHIFT);
    if ui.panel.active() == Some(panels::AT_UNDO) {
        if ctrl && key.code == KeyCode::Char('o') {
            ui.navigation = ui.undo.way_back();
            return false;
        }
        let reads = matches!(
            key.code,
            KeyCode::Esc | KeyCode::Enter | KeyCode::PageUp | KeyCode::PageDown
        );
        // Typing goes on in the input
        if ui.undo.has_arrived() && !reads {
            ui.panel.close();
        }
    }
    match key.code {
        KeyCode::PageDown if ctrl => ui.navigation = Some(tabs::Navigation::Next),
        KeyCode::PageUp if ctrl => ui.navigation = Some(tabs::Navigation::Previous),
        _ if matches!(ui.panel.active(), Some(panels::AT_GRANTS | panels::AT_UNDO))
            && !key.modifiers.is_empty()
            && key.code != KeyCode::BackTab => {}
        _ if form_shortcut(ui, key) => {}
        _ if route_modal(ui, session, key.code) => {}
        // Forms keep their backwards-field navigation; the composer and
        // authorization cards use Shift+Tab without consuming the draft.
        _ if permission_actions::is_shortcut(key) => {
            ack(ui, permission_actions::toggle_permission(session));
        }
        // Ctrl-D quits. Ctrl-C interrupts a running turn wherever the reader is,
        // else clears the input line. Esc drops back to the latest when scrolled
        // up, else closes the list of commands, else interrupts a turn or a
        // compaction.
        KeyCode::Char('d') if ctrl => return true,
        KeyCode::Char('c') if ctrl => {
            if ui.domain.turns.busy() {
                if let Some(session) = session {
                    session.interrupt();
                }
            } else {
                ui.draft.edit().clear();
                ui.draft.reset_selection();
            }
        }
        KeyCode::F(1) => ui.panel.show(AT_COMMANDS),
        KeyCode::Char('l') if ctrl => {
            ui.clear_cards();
            ui.browsing.pin();
        }
        KeyCode::Esc => {
            // What the bar says it does, in the bar's order. A command may have
            // been running for an hour: nobody loses it by going to the bottom.
            let scrolled = ui.browsing.offset() > 0;
            let listing = !ui
                .draft
                .hints(&ui.domain.skills, ui.domain.model.effort())
                .is_empty();
            let running = ui.domain.turns.busy() || ui.compacting();
            if scrolled && (hit.more_below || !running) {
                ui.browsing.pin();
            } else if listing {
                ui.draft.close_hints();
            } else if running {
                if let Some(session) = session {
                    session.interrupt();
                }
            }
        }

        // Scroll the transcript back through history and forward again.
        KeyCode::PageUp => scroll_by(ui, SCROLL_PAGE as isize, hit),
        KeyCode::PageDown => scroll_by(ui, -(SCROLL_PAGE as isize), hit),

        // Expand/collapse the most recent tool card's full output.
        KeyCode::Char('o') if ctrl => toggle_last_tool(ui),

        // Modified Enter remains an edit; plain Enter submits here.
        KeyCode::Enter if !newline => {
            // Commands still work: closing the tab is one of them.
            if ui.ended.is_some() && !ui.draft.editor().text().trim_start().starts_with('/') {
                ack(
                    ui,
                    "This conversation has ended: its ledger could not be written",
                );
                return false;
            }
            let submitted_ns = lattice::input_latency::clock_ns();
            let submitted_at = std::time::Instant::now();
            let (line, kept) = match submission::submit(
                &mut ui.draft,
                &ui.domain.skills,
                ui.domain.model.effort(),
            ) {
                submission::Intent::Empty => return false,
                submission::Intent::Command(line) => return run_slash(ui, &line, session),
                submission::Intent::SkillCandidate(_) => {
                    ack(ui, "Complete the skill name with Tab before submitting");
                    return false;
                }
                submission::Intent::Message { text, kept } => (text, kept),
            };
            // What it starts would be half way there when the files are back, or
            // unknown in the conversation that opens
            let wait = match (ui.undo.is_working(), ui.is_leaving) {
                (true, _) => Some("Files are going back. Send it when that is done"),
                (_, true) => Some("Another conversation is opening. Send it there"),
                _ => None,
            };
            if let Some(wait) = wait {
                let images = ui.draft.take_images(&kept);
                ui.draft.compose(&line, images);
                ack(ui, wait);
                return false;
            }
            // Don't echo locally: the USER_MESSAGE we inject comes straight back
            // from the ledger and `ingest` renders it — one source of truth.
            ui.transcript_cache.get_mut().invalidate();
            // Mid-call input is not a replacement for already streamed text.
            ui.browsing.pin(); // jump back to the latest to watch the reply
                               // Optimistic: light up immediately. The USER_MESSAGE event coming
                               // back from the ledger is authoritative — it advances the turn (via
                               // note_turn_boundary), the same path a background wake takes.
            ui.domain.turns.submitted_input();
            ui.turn_clock.submitted(submitted_at);
            if let Some(session) = session {
                // Only the ones whose placeholder is STILL in the line, in the
                // order they appear there. Deleting a placeholder is how a
                // person cancels a picture, so the buffer decides, not the
                // list of everything that was ever attached.
                let images = ui.draft.take_images(&kept);
                ui.input_latency.submitted(submitted_ns);
                session.send_with_origin(line, images, ui.initial_origin.take());
            }
        }

        // Its own key because ⌘V cannot carry a picture: bracketed paste is
        // text, so a clipboard holding only an image sends nothing at all.
        KeyCode::Char('v') if ctrl => attach_from_clipboard(ui),

        _ => draft_keys::handle(
            &mut ui.draft,
            key,
            hit.input_width,
            &ui.domain.skills,
            ui.domain.model.effort(),
        ),
    }
    false
}

/// What `draw` reports back so the loop can hit-test clicks and clamp scrolling:
/// the transcript's area, the row it is scrolled to, and, per rendered row, the
/// tool card (call id) that owns it — all in terms of the wrapped rows on screen.
#[derive(Default)]
struct Hit {
    /// Text columns from the most recent draw, shared with vertical editing.
    input_width: usize,
    authorization_size: (usize, usize),
    area: ratatui::layout::Rect,
    offset: usize,
    /// Earlier groups were deliberately not laid out, so total height is unknown.
    more_above: bool,
    more_below: bool,
    top: Option<view::TranscriptPosition>,
    owner: Vec<Option<String>>,
    /// The "jump to bottom" button's rect, when scrolled up (else None).
    jump: Option<ratatui::layout::Rect>,
    /// Each status readout's rect and what clicking it opens. This is what
    /// turns the bar from something you read into something you steer by: the
    /// panels stop being things you have to remember a slash command for.
    status: Vec<(ratatui::layout::Rect, Opens)>,
    links: Vec<(ratatui::layout::Rect, String)>,
}

fn on_mouse(ui: &mut Ui, m: ratatui::crossterm::event::MouseEvent, hit: &Hit) {
    use mouse_intent::Intent;
    let authorization = ui.pending_auth().is_some();
    let intent = mouse_intent::interpret(
        m,
        ui.panel.is_visible() && !authorization,
        hit.mouse_targets(),
    );
    if authorization {
        // Keep the transcript inspectable without activating suspended controls.
        match intent {
            Some(Intent::Scroll(delta)) => scroll_by(ui, delta, hit),
            Some(Intent::Jump) => ui.browsing.pin(),
            _ => {}
        }
        return;
    }
    match intent {
        Some(Intent::PanelUp(lines)) => ui.panel.scroll_up(lines),
        Some(Intent::PanelDown(lines)) => ui.panel.scroll_down(lines),
        Some(Intent::Scroll(delta)) => scroll_by(ui, delta, hit),
        Some(Intent::Status(opens)) => open_from_status(ui, opens),
        Some(Intent::Jump) => ui.browsing.pin(),
        Some(Intent::Link(url)) => open_link(ui, &url),
        Some(Intent::Card(id)) => toggle_card(ui, id),
        None => {}
    }
}

impl Hit {
    fn mouse_targets(&self) -> mouse_intent::Targets<'_> {
        mouse_intent::Targets {
            area: self.area,
            offset: self.offset,
            owner: &self.owner,
            jump: self.jump,
            status: &self.status,
            links: &self.links,
        }
    }

    /// Highest the transcript can scroll up (top fully shown).
    fn max_scroll(&self) -> Option<usize> {
        (!self.more_above && !self.more_below)
            .then(|| self.owner.len().saturating_sub(self.area.height as usize))
    }

    #[cfg(test)]
    fn url_at(&self, col: u16, row: u16) -> Option<&str> {
        self.mouse_targets().url_at(col, row)
    }
    #[cfg(test)]
    fn card_at(&self, col: u16, row: u16) -> Option<String> {
        self.mouse_targets().card_at(col, row)
    }
    #[cfg(test)]
    fn jump_at(&self, col: u16, row: u16) -> bool {
        self.mouse_targets().jump_at(col, row)
    }
    #[cfg(test)]
    fn status_at(&self, col: u16, row: u16) -> Option<Opens> {
        self.mouse_targets().status_at(col, row)
    }
}

/// A frame captured headlessly: the text grid, the cursor, and the layout
/// geometry (from `Hit`). Because `draw` is a pure function of the `View`, any
/// state — built in a test or replayed from a ledger — can be snapshotted, so UI
/// checks read structured data instead of a human eyeballing the terminal.
struct FrameSnapshot {
    width: u16,
    height: u16,
    rows: Vec<String>,
    cursor: Option<(u16, u16)>,
    transcript: ratatui::layout::Rect,
    scroll: usize,
    max_scroll: Option<usize>,
    anchor: Option<view::TranscriptPosition>,
    has_before: bool,
    has_after: bool,
    jump: Option<ratatui::layout::Rect>,
    owners: Vec<Option<String>>,
}

impl FrameSnapshot {
    /// Structured form for the `debug-frame` inspector.
    fn to_json(&self) -> Value {
        let rect = |r: ratatui::layout::Rect| serde_json::json!([r.x, r.y, r.width, r.height]);
        serde_json::json!({
            "width": self.width,
            "height": self.height,
            "rows": self.rows.iter().map(|r| r.trim_end()).collect::<Vec<_>>(),
            "cursor": self.cursor.map(|(x, y)| serde_json::json!([x, y])),
            "transcript": rect(self.transcript),
            "scroll": self.scroll,
            "maxScroll": self.max_scroll,
            "anchor": self.anchor,
            "hasBefore": self.has_before,
            "hasAfter": self.has_after,
            "jump": self.jump.map(rect),
            "rowOwners": self.owners,
        })
    }
}

#[cfg(test)]
impl FrameSnapshot {
    /// Whether any row contains `needle`.
    fn has(&self, needle: &str) -> bool {
        self.rows.iter().any(|r| r.contains(needle))
    }

    /// The first row containing `needle` — for asserting on vertical ORDER,
    /// which is the only way to test that one thing is drawn above another.
    fn row_of(&self, needle: &str) -> Option<usize> {
        self.rows.iter().position(|r| r.contains(needle))
    }
}

/// What a key or a click meets on a screen of this size.
#[cfg(test)]
fn drawn(view: &dyn View, w: u16, h: u16) -> Hit {
    let backend = ratatui::backend::TestBackend::new(w, h);
    draw(&mut Terminal::new(backend).unwrap(), view).unwrap()
}

/// Render `view` at `w`×`h` on a headless backend and capture the frame — the
/// heart of the visual-test and `debug-frame` machinery.
fn snapshot(view: &dyn View, w: u16, h: u16) -> FrameSnapshot {
    let mut term =
        Terminal::new(ratatui::backend::TestBackend::new(w, h)).expect("headless backend");
    let hit = draw(&mut term, view).expect("draw");
    let cursor = term.get_cursor_position().ok().map(|p| (p.x, p.y));
    let buf = term.backend().buffer();
    // A wide character (CJK, an emoji) occupies two cells; the second holds
    // no symbol of its own. Walking cell by cell would print it as a stray
    // space and tear every word apart — step over the continuation instead.
    let rows: Vec<String> = (0..h)
        .map(|y| {
            let mut row = String::new();
            let mut x = 0u16;
            while x < w {
                let symbol = buf[(x, y)].symbol();
                row.push_str(symbol);
                x += (UnicodeWidthStr::width(symbol) as u16).max(1);
            }
            row
        })
        .collect();
    FrameSnapshot {
        width: w,
        height: h,
        rows,
        cursor,
        transcript: hit.area,
        scroll: hit.offset,
        max_scroll: hit.max_scroll(),
        anchor: hit.top,
        has_before: hit.more_above,
        has_after: hit.more_below,
        jump: hit.jump,
        owners: hit.owner,
    }
}

/// Render `view` at `w`×`h` and dump the frame as a standalone HTML page.
///
/// The text snapshot everything else uses throws every colour away, which is
/// fine for asserting that one thing is drawn above another and useless for
/// reviewing a palette. This is the seam where a change to the colours can
/// actually be looked at without a terminal.
fn frame_html(view: &dyn View, w: u16, h: u16) -> String {
    let mut term =
        Terminal::new(ratatui::backend::TestBackend::new(w, h)).expect("headless backend");
    draw(&mut term, view).expect("draw");
    let buf = term.backend().buffer();

    // Only the colours this frontend actually spends. Anything else falls back
    // to "inherit", which is the page's own foreground — the same thing a
    // terminal does with a colour it was never told.
    fn css(c: ratatui::style::Color) -> String {
        match c {
            Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
            _ => "inherit".to_string(),
        }
    }
    fn esc(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }

    let mut out = String::from(
        "<!doctype html><meta charset=\"utf-8\"><title>lattice frame</title>\
         <style>body{background:#0b0d13;margin:0;padding:18px}\
         pre{font:14px/1.15 'SF Mono','Menlo','DejaVu Sans Mono',monospace;\
         color:#c6d0e0;margin:0;white-space:pre}</style><pre>",
    );
    for y in 0..h {
        let mut x = 0u16;
        // Runs of one style collapse into one span; a span per cell would make
        // the page an order of magnitude bigger than the frame it shows.
        let (mut run, mut run_style) = (String::new(), None::<Style>);
        let flush = |out: &mut String, run: &mut String, style: &Option<Style>| {
            if run.is_empty() {
                return;
            }
            match style {
                Some(st) => {
                    let mut rules = vec![format!("color:{}", css(st.fg.unwrap_or(Color::Reset)))];
                    if let Some(bg) = st.bg {
                        rules.push(format!("background:{}", css(bg)));
                    }
                    if st.add_modifier.contains(Modifier::BOLD) {
                        rules.push("font-weight:700".into());
                    }
                    if st.add_modifier.contains(Modifier::ITALIC) {
                        rules.push("font-style:italic".into());
                    }
                    out.push_str(&format!(
                        "<span style=\"{}\">{}</span>",
                        rules.join(";"),
                        esc(run)
                    ));
                }
                None => out.push_str(&esc(run)),
            }
            run.clear();
        };
        while x < w {
            let cell = &buf[(x, y)];
            let style = cell.style();
            if run_style != Some(style) {
                flush(&mut out, &mut run, &run_style);
                run_style = Some(style);
            }
            run.push_str(cell.symbol());
            x += (UnicodeWidthStr::width(cell.symbol()) as u16).max(1);
        }
        flush(&mut out, &mut run, &run_style);
        out.push('\n');
    }
    out.push_str("</pre>");
    out
}

fn draw_ui<B: ratatui::backend::Backend>(
    term: &mut Terminal<B>,
    ui: &mut Ui,
) -> std::io::Result<Hit>
where
    B::Error: backend_error::IntoIoError,
{
    draw_ui_on(term, ui, false)
}

/// Draw for a terminal whose own background is `light`, or is not.
fn draw_ui_on<B: ratatui::backend::Backend>(
    term: &mut Terminal<B>,
    ui: &mut Ui,
    light: bool,
) -> std::io::Result<Hit>
where
    B::Error: backend_error::IntoIoError,
{
    let hit = draw_cached(
        term,
        ui,
        Some((&ui.transcript_cache, ui.browsing.folds_revision())),
        light,
    )?;
    if ui.panel.active().is_none() {
        if let Some(top) = hit.top {
            ui.browsing.drawn(top, hit.more_below);
        }
    }
    Ok(hit)
}

fn draw<B: ratatui::backend::Backend>(
    term: &mut Terminal<B>,
    view: &dyn View,
) -> std::io::Result<Hit>
where
    B::Error: backend_error::IntoIoError,
{
    draw_cached(term, view, None, false)
}

fn draw_cached<B: ratatui::backend::Backend>(
    term: &mut Terminal<B>,
    view: &dyn View,
    cache: Option<(&std::cell::RefCell<transcript::Cache>, u64)>,
    light: bool,
) -> std::io::Result<Hit>
where
    B::Error: backend_error::IntoIoError,
{
    let spinner = activity::spinner(view.tick());
    // Candidate commands to suggest under the input (empty unless typing a slash)
    let hint = if view.hints_closed() {
        Vec::new()
    } else {
        slash_matches(&view.input(), view.skills(), &view.effort())
    };
    // The dial replaces the INPUT BOX rather than hovering above it. It is a
    // mode, so leaving the prompt and a spent command on screen beside it
    // would be showing two things where only one is live.
    let dial = view.dial();
    let models = view.models();
    // The picker's height is its own content: one row of names, a blank, a
    // heading, and one line per fact that changes. Measured rather than fixed,
    // because a swap that changes one thing should not be drawn in the space a
    // swap that changes four would need.
    let picker = view
        .picker()
        .map(|cursor| (cursor, picker_lines(&models, cursor)));
    let authorization = view.authorization_prompt()?;
    let size = term
        .size()
        .map_err(backend_error::IntoIoError::into_io_error)?;
    let mode_h = if let Some(prompt) = &authorization {
        let width = size.width.saturating_sub(2) as usize;
        authorization_panel::height(prompt, width, size.height as usize) as u16
    } else {
        match (&dial, &picker) {
            (Some(_), _) => 2,
            (_, Some((_, lines))) => lines.len() as u16,
            _ => 0,
        }
    };
    // Keep the palette compact; its visible window follows the selection.
    // Matching and keyboard navigation still use the complete candidate list.
    let hint_h = if mode_h > 0 {
        0
    } else {
        hint.len().min(candidates::MAX_VISIBLE) as u16
    };
    // The receipt for the command just typed, beside the input box. It cannot
    // coexist with the slash menu (the keystroke that opens the menu clears the
    // receipt), so they take turns in the same place. A blank row above it,
    // like the queued lines have.
    let flash = view
        .flash()
        .filter(|_| hint_h == 0 && (mode_h == 0 || authorization.is_some()));
    let sel = view.hint_sel().min(hint.len().saturating_sub(1));
    // Rendering and cursor navigation use the same wrapped screen rows.
    let input = view.input();
    let input_width = size.width.saturating_sub(4).max(1) as usize;
    let input_layout = lattice::editor::InputLayout::new(&input, input_width);
    let input_h = if mode_h > 0 {
        mode_h
    } else {
        input_layout.rows.len().clamp(1, 6) as u16
    };
    // A dedicated line sits above the input, set off by a blank row on each side
    // (from the output above, from the input below). It shows for the whole turn
    // — through tool runs too, so it never blinks out mid-work — and stays put
    // after the turn ends, settling into "Done" rather than vanishing. It only
    // hides before the very first turn.
    let show_line =
        !view.commands().is_empty() || view.busy() || view.waiting() || view.done_at().is_some();
    // Input submitted while busy waits beside the editor until an ordinary
    // request includes it. Idle submissions go straight into the transcript.
    let queued = view.unseen();
    let queued_h = (queued.len() as u16).min(QUEUED_ROWS);
    // Blank, the line, blank. The trailing blank goes when something waits
    // below it: the waiting lines belong TO that line — what is being worked
    // on, and what has not been heard yet — and a gap between them reads as
    // two unrelated things.
    // The receipt brings its own leading blank, so it counts as "something
    // waits below" for the same reason the queued lines do — otherwise two
    // blanks stack up between the line and the receipt.
    //
    // While commands are waited for, their rows take that line's place, in as
    // much room as everything else leaves. The transcript gives way to a list
    // to choose from, and the blank rows give way to both.
    let tabs_h = u16::from(!view.tabs().is_empty());
    let transcript_h = match view.command_choice() {
        Some(_) => 0,
        None => 3,
    };
    let fixed = tabs_h + queued_h + input_h + 2 + 1;
    // As many rows as the notice needs, once everything else has its own: the
    // line above it with its blank rows, and the blank row it starts with.
    // What is asked comes before the notice, and both before what was said.
    let (above_it, least) = match authorization {
        Some(_) => (0, 0),
        None => (transcript_h + 3, 1),
    };
    let flash_rows: Vec<String> = flash
        .map(|text| {
            let others = fixed + above_it + 1;
            let most = size.height.saturating_sub(others).clamp(least, 6);
            text::rows(text, size.width.saturating_sub(3) as usize, most as usize)
        })
        .unwrap_or_default();
    let flash_h: u16 = match flash_rows.len() {
        0 => 0,
        rows => rows as u16 + 1,
    };
    let left = size.height.saturating_sub(fixed + hint_h + flash_h);
    let transcript_h = match authorization {
        Some(_) => left.min(3),
        None => transcript_h,
    };
    let room = left.saturating_sub(transcript_h);
    let above = u16::from(view.commands().is_empty() || room > 1);
    let mut status = running_commands::lines(view, input_width, (room - above.min(room)) as usize);
    let status_h = status.len().max(1) as u16;
    let below = match (status.is_empty(), queued_h > 0 || flash_h > 0) {
        (_, true) => 0,
        (true, false) => 1,
        (false, false) => u16::from(room > above + status_h),
    };
    let think_h: u16 = if authorization.is_some() && room < above + status_h + below {
        0
    } else if show_line {
        above + status_h + below
    } else {
        0
    };
    // The transcript is full-width with one column of padding a side, and the
    // card heads have to be built to fit it — a head is one line by design, so
    // it is trimmed rather than wrapped, and a trim needs to know to what.
    // Build transcript content only after layout supplies its actual height.
    let mut hit = Hit::default();
    let mut transcript_error = None;
    term.draw(|frame| {
        let mut screen = frame.area();
        if !view.tabs().is_empty() && screen.height > 0 {
            let header = ratatui::layout::Rect::new(screen.x, screen.y, screen.width, 1);
            let line = tabs::line::line(view.tabs(), header.width as usize);
            frame.render_widget(Paragraph::new(line), header);
            screen.y += 1;
            screen.height -= 1;
        }
        // The conversation selector stays visible; the brand rides in the transcript.
        // No pinned brand header — the brand rides at the TOP of the transcript and
        // scrolls up with the conversation (built in `transcript_body`).
        // The slash candidates sit DIRECTLY above the input (after the
        // thinking line), so the menu hugs the box the user is typing in
        // rather than floating up by the "Done" line.
        let areas = Layout::vertical([
            Constraint::Min(transcript_h),   // transcript
            Constraint::Length(think_h),     // thinking line + blank (0 when idle)
            Constraint::Length(queued_h),    // said but not yet in front of the model
            Constraint::Length(hint_h),      // slash candidates (0 when not typing /)
            Constraint::Length(flash_h),     // the last command's receipt (0 when none)
            Constraint::Length(input_h + 2), // input (grows with newlines)
            Constraint::Length(1),           // status
        ])
        .split(screen);

        // The transcript is borderless, full-width, with a thin left gutter. We
        // wrap it ourselves so one row = one screen line: scroll and click
        // hit-testing are then exact, not approximated from unwrapped counts.
        let content = areas[0];
        let inner_w = content.width.saturating_sub(2) as usize; // padding 1 each side
                                                                // The welcome scene rides at the top and scrolls with the talk; it fills
                                                                // the transcript (bar the label lines) so a fresh screen is all globe.
        let art_h = content.height as usize;
        let page = match match cache {
            Some((cache, folds)) => cache
                .borrow_mut()
                .page(view, spinner, inner_w, art_h, folds),
            None => transcript::page(view, spinner, inner_w, art_h),
        } {
            Ok(page) => page,
            Err(error) => {
                transcript_error = Some(error);
                return;
            }
        };
        let more_above = page.before;
        let more_below = page.after;
        let top = page.rows.first().map(|row| row.position);
        let mut rows = Vec::with_capacity(page.rows.len());
        let mut owner = Vec::with_capacity(page.rows.len());
        let mut link_rows = Vec::new();
        for located in page.rows {
            let row = located.row;
            link_rows.extend(
                row.links
                    .into_iter()
                    .map(|(x, width, url)| (rows.len(), x, width, url)),
            );
            rows.push(row.line);
            owner.push(row.owner);
        }
        let visible = content.height as usize;
        let offset = 0;
        // Only visible rows reach the widget; history coordinates never enter u16.
        frame.render_widget(
            Paragraph::new(rows).block(Block::default().padding(Padding::new(1, 1, 0, 0))),
            content,
        );
        // A "jump to bottom" pill floats at the transcript's bottom-right while
        // scrolled up — a clickable shortcut back to the latest (borrowed from
        // Claude Code); Esc and the wheel do the same.
        let mut jump = None;
        if more_below && view.scroll() > 0 {
            let label = " ↓ jump to bottom ";
            let bw = label.chars().count() as u16;
            if content.width > bw + 2 && content.height > 0 {
                let brect = ratatui::layout::Rect {
                    x: content.x + content.width - bw - 1,
                    y: content.y + content.height - 1,
                    width: bw,
                    height: 1,
                };
                frame.render_widget(
                    Paragraph::new(Line::from(Span::styled(
                        label,
                        Style::default().fg(FG).bg(USER_BG),
                    ))),
                    brect,
                );
                jump = Some(brect);
            }
        }
        hit = Hit {
            input_width,
            authorization_size: (0, 0),
            area: content,
            offset,
            more_above,
            more_below,
            top,
            owner,
            jump,
            status: Vec::new(),
            links: if view.panel().is_some() {
                Vec::new()
            } else {
                link_rows
                    .into_iter()
                    .filter_map(|(row, x, width, url)| {
                        (row >= offset && row < offset + visible).then(|| {
                            (
                                ratatui::layout::Rect::new(
                                    content.x + 1 + x as u16,
                                    content.y + (row - offset) as u16,
                                    width as u16,
                                    1,
                                ),
                                url,
                            )
                        })
                    })
                    .collect()
            },
        };

        // The panel takes the transcript's place while it is open. A mode: the
        // conversation is still there, it is simply not what you are looking at.
        //
        // Painted OVER the transcript rather than instead of it, because
        // "instead" meant returning early from the frame — which also skipped
        // the input box and the status bar, and the status bar is where it
        // says how to get out. `Clear` wipes the rows the panel does not fill,
        // so no transcript shows through beneath it.
        if let Some(at) = view.panel().filter(|_| authorization.is_none()) {
            frame.render_widget(ratatui::widgets::Clear, areas[0]);
            let mut lines = panel_lines(at, view, areas[0].width as usize);
            let height = areas[0].height as usize;
            // The tab row stays put; the body under it scrolls. Without this
            // the panel simply ended at the bottom of the terminal and said
            // nothing — the chart and the cache table were not "below the
            // fold", they were gone.
            const HEAD: usize = 2;
            if lines.len() > height {
                let body = height.saturating_sub(HEAD + 1);
                let most = lines.len().saturating_sub(HEAD).saturating_sub(body);
                let at_line = view.panel_scroll().min(most);
                let mut shown: Vec<Line> = lines.drain(..HEAD.min(lines.len())).collect();
                shown.extend(lines.into_iter().skip(at_line).take(body));
                let more = most.saturating_sub(at_line);
                shown.push(Line::from(Span::styled(
                    if more > 0 {
                        format!("   ↓ {more} more lines")
                    } else if at_line > 0 {
                        "   ↑ back to the top".to_string()
                    } else {
                        String::new()
                    },
                    Style::default().fg(ACCENT),
                )));
                lines = shown;
            }
            frame.render_widget(Paragraph::new(lines), areas[0]);
        }

        // Slash candidates, listed just above the input while typing a command;
        // the highlighted one (arrow-key selection) gets a ▸ marker and brightens.
        if hint_h > 0 {
            let hint_lines = candidates::lines(
                &hint,
                sel,
                areas[3].height as usize,
                areas[3].width as usize,
            );
            frame.render_widget(Paragraph::new(hint_lines), areas[3]);
        }

        // The thinking line rides on the MIDDLE row of its region; the rows above
        // and below stay blank, setting it off from the output and the input.
        // Busy → a breathing dot and a phrase (working if it's writing or running
        // a tool, else thinking); finished → the dot settles and the phrase is
        // wiped and typed over to "Done".
        if think_h > 0 {
            if status.is_empty() {
                status.push(activity::line(view, areas[1].width as usize));
            }
            frame.render_widget(
                Paragraph::new(std::mem::take(&mut status)),
                ratatui::layout::Rect {
                    y: areas[1].y + above,
                    height: areas[1].height.saturating_sub(above).clamp(1, status_h),
                    ..areas[1]
                },
            );
        }

        if queued_h > 0 {
            let dim = Style::default().fg(DIM);
            let rows: Vec<Line> = queued
                .iter()
                .take(QUEUED_ROWS as usize)
                .enumerate()
                .map(|(i, text)| {
                    let last = i + 1 == queued.len().min(QUEUED_ROWS as usize);
                    let more = queued.len() as u16 - queued_h;
                    let tail = if last && more > 0 {
                        format!("  (+{more})")
                    } else {
                        String::new()
                    };
                    Line::from(vec![
                        // Same column as the line above it, which is the
                        // same column as the ❯ of the input box below and of
                        // every question in the transcript — one left edge for
                        // everything the person is looking at right now.
                        Span::styled(" ⎿ ", dim),
                        Span::styled(clip(text, 60), dim.add_modifier(Modifier::ITALIC)),
                        Span::styled(tail, dim),
                    ])
                })
                .collect();
            frame.render_widget(Paragraph::new(rows), areas[2]);
        }

        let caret = Style::default().fg(ACCENT).add_modifier(Modifier::BOLD);
        // The receipt sits on the BOTTOM row of its region; the row above it
        // stays blank, setting it off from whatever the transcript ended with.
        // Dim, because it is the frontend talking, not the conversation.
        if flash_h > 0 {
            let mut at = areas[4];
            let rows: Vec<Line> = flash_rows
                .iter()
                .map(|row| Line::from(Span::styled(format!("  {row}"), Style::default().fg(DIM))))
                .collect();
            at.y += 1;
            at.height = at.height.saturating_sub(1);
            frame.render_widget(Paragraph::new(rows), at);
        }

        let input_area = areas[5];
        hit.input_width = input_width;
        let visible_height = input_area.height.saturating_sub(2) as usize;
        let first_input_row = input_layout.visible_start(view.cursor(), visible_height);
        // Row 0 gets the ❯ prompt; continuation rows a matching 2-space indent.
        // Unless the dial has the box, in which case there is no prompt at
        // all — that absence is what says a mode is running.
        let input_lines: Vec<Line> = if let Some(prompt) = &authorization {
            hit.authorization_size = (input_area.width.saturating_sub(2) as usize, visible_height);
            authorization_panel::lines(prompt, hit.authorization_size.0, hit.authorization_size.1)
        } else {
            match (dial, &picker) {
                (Some(cursor), _) => dial_lines(&view.effort(), cursor),
                (_, Some((_, lines))) => lines.clone(),
                _ => input_layout
                    .rows
                    .iter()
                    .enumerate()
                    .skip(first_input_row)
                    .take(visible_height)
                    .map(|(i, row)| {
                        Line::from(vec![
                            Span::styled(if i == 0 { "❯ " } else { "  " }, caret),
                            Span::styled(row.to_string(), Style::default().fg(FG)),
                        ])
                    })
                    .collect(),
            }
        };
        frame.render_widget(
            Paragraph::new(input_lines).block(
                Block::default()
                    .borders(Borders::TOP | Borders::BOTTOM)
                    .border_style(Style::default().fg(if view.busy() { DIM } else { RULE }))
                    .padding(Padding::horizontal(1)),
            ),
            input_area,
        );
        // Park the real (blinking) terminal cursor at the logical cursor's row
        // and column, so the typing position is exactly where it appears.
        if visible_height > 0 && input_area.width > 0 && mode_h == 0 {
            let (row, column) = input_layout.position(view.cursor());
            let x = (input_area.x as usize + 3 + column)
                .min(input_area.right().saturating_sub(1) as usize) as u16;
            let y = input_area.y
                + 1
                + row.saturating_sub(first_input_row).min(visible_height - 1) as u16;
            frame.set_cursor_position((x, y));
        }

        // The status bar shows only what isn't already obvious: while scrolled,
        // how to get back; with the slash menu open, how to drive it; while busy,
        // how to interrupt; while typing, clear/newline; and — resident when the
        // line is empty — how to quit.
        let dimmed = Style::default().fg(DIM);
        // A MODE clears the readouts. What you need then is the way out, not
        // a report on things you cannot touch until you take it — and the way
        // out is written in these keys and nowhere else, which is also why this
        // half of the bar is not configurable.
        let scrolled = "⌃ scrolled up";
        let (keys, mode): (&[&str], bool) = if authorization.is_some() {
            (authorization_panel::KEYS, true)
        } else if view.command_choice().is_some() {
            (running_commands::LIST_KEYS, true)
        } else if view.panel().is_some() {
            (key_help::panel(view), true)
        } else if view.scroll() > 0 && more_below {
            (&[scrolled, "wheel/PgUp/PgDn", "Esc to bottom"], true)
        } else if dial.is_some() {
            (&["← → choose", "Enter set", "Esc cancel"], true)
        } else if picker.is_some() {
            (&["← → choose", "Enter switch", "Esc cancel"], true)
        } else if hint_h > 0 {
            (&["↑↓ select", "Tab fill", "Enter run", "Esc cancel"], true)
        } else if view.busy() || view.compacting() {
            (&["Esc interrupt"], false)
        } else if !view.input().is_empty() {
            (&["Ctrl-C clear", "⌥⏎ newline"], false)
        } else {
            (&["Ctrl-D quit"], false)
        };

        const PAD: usize = 2; // one column of margin at each end
        let mut bar = areas[6];
        if view.interface_permission() && bar.width >= 10 {
            let padding = u16::from(bar.width > 10);
            let badge =
                ratatui::layout::Rect::new(bar.right() - 10 - padding, bar.y, 10, bar.height);
            frame.render_widget(
                Paragraph::new("permission").style(Style::default().fg(ratatui::style::Color::Red)),
                badge,
            );
            bar.width -= 10 + padding;
        }
        let mut key_spans: Vec<Span> = Vec::new();
        for key in key_help::fit(keys, (bar.width as usize).saturating_sub(PAD)) {
            if !key_spans.is_empty() {
                key_spans.push(Span::styled(key_help::JOIN, dimmed));
            }
            let style = if key == scrolled {
                Style::default().fg(ACCENT)
            } else {
                dimmed
            };
            key_spans.push(Span::styled(key, style));
        }
        let keys_w: usize = key_spans.iter().map(|s| wrap::str_cols(&s.content)).sum();
        let mut state = if mode { Vec::new() } else { status_state(view) };
        // Too narrow: shed readouts from the far end, one at a time, and never
        // a key. The keys are the half that tells you what to press, so the
        // half that goes is the half that only tells you where you are. Before
        // this the whole row was simply cut at the terminal's edge, mid-word
        // and without an ellipsis — and it was the keys that lost their tail.
        let width = |state: &[status::Segment]| -> usize {
            let text: usize = state.iter().map(|s| wrap::str_cols(&s.text)).sum();
            let joins = state.len().saturating_sub(1) * 3; // " · "
            PAD + text + joins + PAD + keys_w + PAD
        };
        while !state.is_empty() && width(&state) > bar.width as usize {
            state.pop();
        }

        // The KEYS take the left. The eye goes there first — it is where the
        // prompt sits, where every question in the transcript starts, and where
        // reading begins — so it belongs to what you can do, not to where you
        // are. The readouts take the right edge.
        //
        // It also settles a wobble: in a mode there are no readouts, and with
        // the keys on the right they used to slide across the row as the mode
        // opened and closed. Now they never move at all.
        let mut spans: Vec<Span> = vec![Span::raw("  ")];
        spans.extend(key_spans);

        let state_w: usize = state.iter().map(|s| wrap::str_cols(&s.text)).sum::<usize>()
            + state.len().saturating_sub(1) * 3;
        let gap = (bar.width as usize).saturating_sub(PAD + keys_w + state_w + PAD);
        spans.push(Span::raw(" ".repeat(gap)));

        let mut at = bar.x + (PAD + keys_w + gap) as u16;
        for (i, seg) in state.iter().enumerate() {
            if i > 0 {
                spans.push(Span::styled(" · ", dimmed));
                at += 3;
            }
            let w = wrap::str_cols(&seg.text) as u16;
            hit.status.push((
                ratatui::layout::Rect {
                    x: at,
                    y: bar.y,
                    width: w,
                    height: 1,
                },
                seg.opens,
            ));
            at += w;
            spans.push(Span::styled(seg.text.clone(), seg.style));
        }
        frame.render_widget(Paragraph::new(Line::from(spans)), bar);

        // Last, so that no widget has to know what it is drawn on.
        if light {
            backdrop::paint(frame.buffer_mut());
        }
    })
    .map_err(backend_error::IntoIoError::into_io_error)?;
    if let Some(error) = transcript_error {
        return Err(error);
    }
    Ok(hit)
}

/// Which readouts the user asked for, from `preferences.json`:
///
/// ```json
/// { "statusBar": ["model", "context", "effort", "cwd"] }
/// ```
///
/// An ordered list of names this frontend knows, and deliberately NOT a
/// template language. A format string would be a mechanism with exactly one
/// consumer, invented before anyone asked for it; the day someone needs their
/// own wording is the day it earns its way in.
///
/// Anything unrecognised is dropped rather than refused. This is a look, not a
/// contract — a typo here should cost a readout, not a start.
fn configured_bar() -> Vec<String> {
    status::bar_from(lattice::preferences::get("statusBar"))
}

/// Compose readouts with this frontend's palette; selection rules live in status.
fn status_state(view: &dyn View) -> Vec<status::Segment> {
    status::readouts(view, DIM, WARM)
}

/// Open what a status readout describes. The same states the slash commands
/// reach, entered the same way — the bar is another door onto them, not a
/// second implementation of them.
fn open_from_status(ui: &mut Ui, opens: Opens) {
    match opens {
        Opens::Models => {
            ui.panel.show_models(ui.domain.model.catalog().now);
        }
        Opens::Effort => ui.controls.open_dial(ui.domain.model.effort()),
        Opens::Context => ui.panel.show(AT_CONTEXT),
        Opens::Background => ui.panel.show(AT_BACKGROUND),
        Opens::Config => ui.panel.show(AT_CONFIG),
    }
    // Status clicks reset scroll, including Effort; slash commands and F1 do not.
    ui.panel.reset_scroll();
}

/// How many lines a PageUp/PageDown moves the transcript.
const SCROLL_PAGE: usize = 10;

/// Scroll the transcript up (positive) or down (negative), clamped against the
/// row geometry `draw` reported. `scroll` counts rows up from the bottom.
fn scroll_by(ui: &mut Ui, delta: isize, hit: &Hit) {
    ui.browsing.scroll(
        delta,
        hit.top,
        hit.more_above,
        hit.more_below,
        hit.max_scroll(),
    );
}

/// Expand or collapse the tool card with this call id.
fn toggle_card(ui: &mut Ui, id: String) {
    ui.browsing.toggle(id);
}

/// Expand or collapse the last run of work — the thinking and tool calls of
/// the most recent turn. One key, one target: the user should not have to know
/// whether the last thing was a thought, a tool's output, or a whole folded
/// run of both.
fn toggle_last_tool(ui: &mut Ui) {
    // The LAST run, keyed the same way the renderer keys it, so the key that
    // folds it is the key that unfolds it
    let mut end = ui.entry_count();
    let mut id = None;
    while end > 0 {
        match ui.transcript_group(end - 1) {
            Ok(group) => {
                if group
                    .entries
                    .first()
                    .is_some_and(|entry| matches!(entry, Entry::Tool(_) | Entry::Thinking(_)))
                {
                    id = group_key(&group.entries);
                    break;
                }
                end = group.first;
            }
            Err(error) => {
                ui.flash = Some(format!("Cannot read previous work: {error}"));
                return;
            }
        }
    }
    if let Some(id) = id {
        ui.browsing.toggle(id);
    }
}

/// How many not-yet-heard lines show above the input before the rest become
/// a count. The box the user types in must not be pushed off screen by them.
const QUEUED_ROWS: u16 = 3;

#[cfg(test)]
#[path = "input_audit.rs"]
mod input_audit;

#[cfg(test)]
#[path = "background_baseline.rs"]
mod background_baseline;

#[cfg(test)]
#[path = "compact_tests.rs"]
mod compact_tests;

#[cfg(test)]
#[path = "interruption_tests.rs"]
mod interruption_tests;
#[cfg(test)]
#[path = "narrow_tests.rs"]
mod narrow_tests;

#[cfg(test)]
#[path = "terminal_host/tests.rs"]
mod tests;
