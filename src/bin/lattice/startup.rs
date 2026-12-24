//! Launch prerequisites and locations, plus the one-shot first-frame observation.
//! This module does not build a kernel, enter terminal modes, or install UI state.

use crate::cli::Resume;
use lattice::preset::PresetConfig;
use std::path::{Path, PathBuf};

/// Keep failure order shared by the terminal and daemon. The prompt inspector
/// deliberately uses only `report_catalog`, not these launch prerequisites.
pub(super) fn config() -> std::io::Result<PresetConfig> {
    let cfg = PresetConfig::from_env();
    require_key(&cfg);
    report_catalog(&cfg);
    ensure_workspace(cfg.workspace.as_ref())?;
    Ok(cfg)
}

/// Local credential readiness only; this does not authenticate with a provider.
pub(super) fn has_key(cfg: &PresetConfig) -> bool {
    cfg.adapter == "scripted"
        || !cfg.key_env.is_empty() && std::env::var(&cfg.key_env).is_ok_and(|v| !v.is_empty())
}

fn require_key(cfg: &PresetConfig) {
    if let Some(problem) = missing_key(cfg) {
        eprintln!("{problem}");
        std::process::exit(1);
    }
}

/// What to do about a model without a key, if there is no key.
pub(super) fn missing_key(cfg: &PresetConfig) -> Option<String> {
    if has_key(cfg) {
        return None;
    }
    let catalog = lattice::models::load();
    let mut help = if catalog.iter().any(|entry| entry.key_present()) {
        format!(
            "{:?} has no key, and this launch asked for it.\n\n",
            cfg.model
        )
    } else {
        "no model this installation can reach.\n\n".to_string()
    };
    if catalog.is_empty() {
        help += "  the model catalog is empty\n";
    } else {
        help += "  configured models:\n";
        for entry in &catalog {
            let key = if entry.key_env.is_empty() {
                "names no key".to_string()
            } else if entry.key_present() {
                format!("{} is set", entry.key_env)
            } else {
                format!("{} is NOT set", entry.key_env)
            };
            let mark = if entry.key_present() { "✓" } else { " " };
            help += &format!("   {mark} {:<12} {:<24} {}\n", entry.id, entry.model, key);
        }
    }
    let where_to = lattice::models::path()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "~/.lattice/models.json".to_string());
    help += &format!(
        r#"
  set the key of one of them, or write a model into the catalog:

    {where_to}

      {{"models": {{"my-model": {{
          "adapter": "openai", "model": "…",
          "baseUrl": "https://…", "apiKey": "…"
      }}}}}}

  `apiKey` holds the key itself; `apiKeyEnv` holds the NAME of a
  variable holding it. A key in the file is a key on disk that this
  agent can read — see the note in schemas/model_catalog.json.

  Or run with no model at all: LATTICE_SCRIPTED=1"#
    );
    Some(help)
}

/// Report malformed catalog entries while there is still a plain terminal.
pub(super) fn report_catalog(cfg: &PresetConfig) {
    for problem in &cfg.catalog_problems {
        eprintln!("warning: {problem}");
    }
}

/// Filesystem tools and shell children start here when confined. Without an
/// explicit workspace they use the existing process directory; create nothing.
pub(super) fn ensure_workspace(workspace: Option<&String>) -> std::io::Result<()> {
    match workspace {
        Some(dir) => std::fs::create_dir_all(dir),
        None => Ok(()),
    }
}

pub(super) fn home() -> PathBuf {
    #[cfg(test)]
    crate::terminal_host::test_support::assert_own_home();
    PathBuf::from(std::env::var("HOME").unwrap_or_default())
}

/// The files the panels read, resolved once at launch.
pub(super) fn user_files() -> lattice::view::UserFiles {
    lattice::view::UserFiles {
        home: home(),
        preferences: lattice::preferences::path(),
        catalog: lattice::models::path(),
    }
}

/// The expert host and the panel must agree on this location. Unlike `home`,
/// an absent or non-text HOME leaves this location unknown, not relative.
pub(super) fn experts_dir() -> Option<PathBuf> {
    #[cfg(test)]
    crate::terminal_host::test_support::assert_own_home();
    std::env::var("HOME")
        .ok()
        .map(|home| PathBuf::from(home).join(".lattice").join("experts"))
}

/// Real conversations, newest by name rather than modification time. The
/// shared ledger index handles empty files and all supported layouts. Project
/// selection uses the process directory, not the tool confinement setting.
fn past_ledgers(home: &Path) -> Vec<PathBuf> {
    let mut ledgers = match std::env::current_dir() {
        Ok(cwd) => lattice::ledgers::here(home, &cwd),
        Err(_) => lattice::ledgers::all(home),
    };
    ledgers.retain(|ledger| !is_unseen(ledger));
    ledgers
}

/// In a conversation that is made while the person is in another one, until
/// they are in it. If Lattice ends before that, nobody knows of it, and going on
/// with the newest one must not lead there.
const UNSEEN: &str = "unseen";

pub(super) fn nobody_has_seen(ledger: &Path) -> std::io::Result<()> {
    std::fs::write(ledger.join(UNSEEN), "")
}

pub(super) fn has_been_seen(ledger: &Path) -> std::io::Result<()> {
    std::fs::remove_file(ledger.join(UNSEEN))
}

fn is_unseen(ledger: &Path) -> bool {
    ledger.join(UNSEEN).exists()
}

/// The host that `lattice -p` records, also in the names of its ledgers.
pub(super) const SCRIPTED: &str = "print";

/// Whether a script opened this conversation: `<date>-<time>-print-<suffix>`.
fn is_scripted(ledger: &Path) -> bool {
    ledger
        .file_stem()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.split('-').nth(2) == Some(SCRIPTED))
}

/// The newest conversation of this project that a script opened, or that a
/// person did. Neither gets in the way of the other: a script run a hundred
/// times does not hide the conversation somebody wants to go on with.
fn latest(home: &Path, scripted: bool) -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok();
    let newest = match &cwd {
        Some(cwd) => lattice::ledgers::latest_here(home, cwd),
        None => lattice::ledgers::all(home).into_iter().next(),
    };
    // Looking at every conversation takes longer, and is seldom needed
    newest
        .filter(|ledger| is_scripted(ledger) == scripted && !is_unseen(ledger))
        .or_else(|| {
            past_ledgers(home)
                .into_iter()
                .find(|ledger| is_scripted(ledger) == scripted)
        })
}

/// The ledger of a run without a terminal.
pub(super) fn scripted_ledger(home: &Path, from: Resume) -> std::io::Result<LedgerSelection> {
    match from {
        Resume::Fresh => {
            let stamp = jiff::Timestamp::now().strftime("%Y%m%d-%H%M%S").to_string();
            let directory = lattice::ledgers::dir(home);
            std::fs::create_dir_all(&directory)?;
            // Several may start in the same second
            let name = lattice::ledgers::name_for(&stamp, SCRIPTED, Some(&suffix()));
            Ok(LedgerSelection::Fresh(directory.join(name)))
        }
        Resume::Latest => latest(home, true)
            .map(LedgerSelection::Resume)
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "no earlier run of -p in this directory to continue",
                )
            }),
        named => ledger_for(home, named).map(|(path, _)| LedgerSelection::Resume(path)),
    }
}

/// Eight hexadecimal digits that no other run is likely to have.
fn suffix() -> String {
    use std::hash::{BuildHasher, Hasher};
    let random = std::collections::hash_map::RandomState::new();
    format!("{:08x}", random.build_hasher().finish() as u32)
}

/// Choose a ledger without opening it. A fresh launch creates only its parent.
pub(super) fn ledger_for(home: &Path, resume: Resume) -> std::io::Result<(PathBuf, bool)> {
    match resume {
        Resume::Fresh => {
            let stamp = jiff::Timestamp::now().strftime("%Y%m%d-%H%M%S").to_string();
            let dir = lattice::ledgers::dir(home);
            std::fs::create_dir_all(&dir)?;
            Ok((
                dir.join(lattice::ledgers::name_for(&stamp, "tui", None)),
                false,
            ))
        }
        Resume::Latest => match latest(home, false) {
            Some(path) => Ok((path, true)),
            None => Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!(
                    "no conversation of this directory to continue in {}",
                    lattice::ledgers::dir(home).display()
                ),
            )),
        },
        Resume::Named(which) => {
            let bare = which
                .strip_suffix(".jsonl")
                .or_else(|| which.strip_suffix(".ledger"))
                .unwrap_or(&which);
            // Across layouts, still within this project's visible conversations.
            if let Some(path) = past_ledgers(home)
                .into_iter()
                .find(|p| p.file_stem().is_some_and(|s| s == bare))
            {
                return Ok((path, true));
            }
            let recent: Vec<String> = past_ledgers(home)
                .iter()
                .take(5)
                .filter_map(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
                .collect();
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!(
                    "no conversation called {bare:?}. The most recent are:\n  {}",
                    recent.join("\n  ")
                ),
            ))
        }
    }
}

/// The place and the stream of a conversation that is about to branch from
/// another one. Its name is newer than any other, so `-c` opens it.
pub(super) fn new_branch(home: &Path) -> std::io::Result<(PathBuf, String)> {
    let directory = lattice::ledgers::dir(home);
    std::fs::create_dir_all(&directory)?;
    let mut at = jiff::Timestamp::now();
    loop {
        let stamp = at.strftime("%Y%m%d-%H%M%S").to_string();
        let path = directory.join(lattice::ledgers::name_for(&stamp, "tui", None));
        // The one it branches from may have been opened this very second.
        if !path.try_exists()? {
            return Ok((path, format!("st_{stamp}-{}", suffix())));
        }
        at += jiff::SignedDuration::from_secs(1);
    }
}

/// Product intent must survive selection until the actual storage open.
#[derive(Clone, Debug)]
pub(super) enum LedgerSelection {
    Fresh(PathBuf),
    Resume(PathBuf),
}

impl LedgerSelection {
    pub(super) fn path(&self) -> &Path {
        match self {
            Self::Fresh(path) | Self::Resume(path) => path,
        }
    }

    pub(super) fn reopened(&self) -> bool {
        matches!(self, Self::Resume(_))
    }
}

/// Capture existing history without creating a fresh ledger parent for a wizard.
pub(super) struct ConversationSelection(Option<PathBuf>);

impl ConversationSelection {
    pub(super) fn capture(home: &Path, resume: Resume) -> std::io::Result<Self> {
        match resume {
            Resume::Fresh => Ok(Self(None)),
            other => ledger_for(home, other).map(|(path, _)| Self(Some(path))),
        }
    }

    pub(super) fn finish(self, home: &Path) -> std::io::Result<LedgerSelection> {
        match self.0 {
            Some(path) => {
                std::fs::metadata(&path)?;
                Ok(LedgerSelection::Resume(path))
            }
            None => ledger_for(home, Resume::Fresh).map(|(path, _)| LedgerSelection::Fresh(path)),
        }
    }
}

pub(super) struct Trace {
    started_at: String,
    timer: lattice::startup::PhaseTimer,
    resumed: bool,
    history_events: usize,
    replay_memory: lattice::memory::Breakdown,
}

impl Trace {
    /// Called before argument interpretation, not when entering terminal mode.
    pub fn start() -> Self {
        let timer = lattice::startup::PhaseTimer::start();
        Self {
            started_at: lattice::timestamp::now_millis(),
            timer,
            resumed: false,
            history_events: 0,
            replay_memory: Default::default(),
        }
    }

    pub fn checkpoint(&mut self, phase: &str) {
        self.timer.checkpoint(phase);
    }

    pub fn selected(&mut self, reopened: bool) {
        self.resumed = reopened;
        self.checkpoint("ledger_select");
    }

    /// The caller freezes this boundary only after subscription and terminal setup.
    pub fn history_snapshot(&mut self, through: u64) {
        self.history_events = through as usize;
        self.checkpoint("history_snapshot");
    }

    pub fn replay_memory(&mut self) -> &mut lattice::memory::Breakdown {
        &mut self.replay_memory
    }

    /// Consume only after a successful draw. This neither writes the note nor
    /// claims that the display hardware has presented the frame.
    pub fn first_frame(
        pending: &mut Option<Self>,
        kernel: &lattice::startup::Timings,
    ) -> Option<lattice::session::StartupNote> {
        pending.take().map(|trace| lattice::session::StartupNote {
            started_at: trace.started_at,
            first_frame_at: lattice::timestamp::now_millis(),
            resumed: trace.resumed,
            history_events: trace.history_events,
            frontend: trace.timer.finish("first_draw"),
            kernel: kernel.clone(),
            replay_memory: trace.replay_memory,
            history: serde_json::Value::Null,
            ui_counts: serde_json::Value::Null,
        })
    }
}

#[cfg(test)]
#[path = "startup/tests.rs"]
mod tests;
