//! Real terminal acquisition and shutdown. The loop borrows resources; it does
//! not acquire them, join sessions, restore terminal modes, or write the index.
use super::*;
use ratatui::crossterm::{
    event::{
        DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
        EnableFocusChange, EnableMouseCapture,
    },
    execute, terminal,
};
use std::io::Write;

#[path = "lifecycle/killed.rs"]
mod killed;

pub(crate) fn run_tui(resume: Resume, mut startup: StartupTrace) -> std::io::Result<()> {
    // Resolve existing history read-only before a potentially long wizard.
    // Fresh allocation must wait until the user actually completes setup.
    let selected = startup::ConversationSelection::capture(&home(), resume)?;
    let Some(cfg) = crate::setup::prepare()? else {
        return Ok(());
    };
    startup.checkpoint("setup");
    startup::report_catalog(&cfg);
    startup::ensure_workspace(cfg.workspace.as_ref())?;
    startup.checkpoint("config");
    let selected = selected.finish(&home())?;
    let reopened = selected.reopened();
    startup.selected(reopened);
    let ledger_at = selected.path().to_owned();
    // The brand's meta line: model · where the tools are working. Confined,
    // that is the workspace; open, the directory lattice was started in.
    let workspace = cfg.workspace.clone().unwrap_or_else(|| {
        std::env::current_dir()
            .map(|d| d.display().to_string())
            .unwrap_or_else(|_| ".".to_string())
    });
    let title = format!("{} · {}", cfg.model, workspace);

    // Read off the config before it moves into the session thread: the
    // palette needs this model's rungs and where the dial landed after the
    // environment and the saved preference had their say.
    let effort = EffortView {
        rungs: lattice::preset::running_entry(&cfg).effort_rungs(),
        now: cfg
            .thinking
            .as_ref()
            .map(|value| value.as_str().unwrap_or("off").to_string()),
    };
    let models = model_catalog::from_config(&cfg);
    // Taken before the config moves into the kernel-building closure
    let running = lattice::preset::running_entry(&cfg);
    // The same manifest the kernel is about to be built from, read here so the
    // panel can say what is assembled. Anything the overlay put in is removable;
    // the base assembly is not — see `View::components`.
    let parts = session_build::preview(&cfg);

    // Where a subagent runs. One template per expert, built on the session's
    // thread from the frontend's final model selection.
    let expert_cfg = cfg.clone();
    let recipe_cfg = cfg.clone();
    let streams: Box<dyn FnOnce() -> lattice::StreamHost + Send> = Box::new(move || {
        // Keep the model explicitly selected in setup, including launch-only overrides.
        // Experts disappear after answering; their ledgers remain readable.
        lattice::preset::expert_host(&expert_cfg).with_ledger_path(|stream| {
            let dir = experts_dir()?;
            std::fs::create_dir_all(&dir).ok();
            Some(lattice::ledgers::named_path(&dir, stream))
        })
    });

    // The host's half of installing a tool: the agent asks, the trust card
    // gets the human's y/n, and this is who actually rewires the kernel.
    startup.checkpoint("prepare");
    let tab_config = cfg.clone();
    let experts = lattice::session::Experts {
        streams,
        host: Box::new(move || {
            let recipe = lattice::preset::expert_recipe(&recipe_cfg);
            lattice::subagent_host::SubagentHost::new().with_recipe(Some(recipe))
        }),
    };
    let session = Session::spawn_with_experts(
        "ui",
        Some(lattice::workshop::Workshop::standard()),
        Some(experts),
        move |render_tx| session_build::build_selected(render_tx, &cfg, selected),
    )
    .map_err(std::io::Error::other)?;
    let main_stream = session.log_reader().stream().to_owned();
    startup.checkpoint("session_start");

    // The ledger now exists. Capture before entering raw/full-screen mode,
    // and keep stderr off-screen until all background sessions finish.
    let acquire = (|| {
        let diagnostics =
            diagnostics::Capture::start(&lattice::contracts::document::documents_dir(&ledger_at))?;
        Ok((diagnostics, Screen::enter()?))
    })();
    let (mut diagnostics, mut screen) = match acquire {
        Ok(resources) => resources,
        Err(error) => {
            session.request_shutdown();
            if let Err(failure) = session.finish_shutdown() {
                eprintln!("startup cleanup failed: {failure}");
            }
            return Err(error);
        }
    };

    // Subscription is already active. Freeze its overlap boundary without
    // allocating a second object tree for the entire conversation.
    startup.checkpoint("terminal_setup");
    let history_end = if reopened {
        session.log_reader().snapshot_end()
    } else {
        0
    };
    startup.history_snapshot(history_end);
    let (result, mut children, mut closing) = tui_loop(
        &mut screen.term,
        &mut screen.input,
        session,
        Some(startup),
        initialization::Main {
            title,
            workspace,
            effort,
            models,
            running,
            history_end,
            documents: Some(lattice::contracts::document::documents_dir(&ledger_at)),
            parts,
            expert_dir: experts_dir(),
            stream_id: main_stream.clone(),
            tab_config,
            main_ledger: ledger_at.clone(),
        },
        &mut diagnostics,
    );

    // Not the one from the start, if the person went on with another one.
    let (session, ledger_at) = children.take_main().expect("the tabs own it");
    // It is taken up again when everything has been closed.
    let (result, crash) = match result {
        Ok(result) => (result, None),
        Err(crash) => (Err(std::io::Error::other("it crashed")), Some(crash)),
    };
    session.request_shutdown();
    closing.timer.checkpoint("request_stop");
    // Attempt every restoration before joining any session, even on failure.
    let [raw_result, screen_result, cursor_result] = screen.leave();
    if crash.is_some() {
        // Before anything that takes time or can fail.
        diagnostics.crashed();
    }
    closing.timer.checkpoint("terminal_restore");
    let children = children.finish();
    closing.timer.checkpoint("children_finish");
    let recorded = (|| {
        let main = session.finish_shutdown().map_err(std::io::Error::other)?;
        closing.timer.checkpoint("main_finish");
        let entry = lattice::ledgers::summarize_reader(&ledger_at, &main.log.reader());
        closing.timer.checkpoint("index_summary");
        let errors = [
            ("terminal_raw", raw_result.as_ref().err()),
            ("terminal_screen", screen_result.as_ref().err()),
            ("terminal_cursor", cursor_result.as_ref().err()),
            ("frontend", result.as_ref().err()),
            ("index_summary", entry.as_ref().err()),
        ]
        .into_iter()
        .filter_map(|(phase, error)| error.map(|e| format!("{phase}: {e}")))
        .collect();
        let final_event = closing.record(main, children, errors)?;
        let mut entry = entry?;
        // Include the final observation without another history traversal. The
        // observation cannot measure its own append or this small index write.
        if let Some(entry) = entry.as_mut() {
            entry["events"] = json!(final_event.seq);
            entry["last"] = json!(final_event.time);
            entry["bytes"] = json!(std::fs::metadata(&ledger_at)?.len());
            lattice::ledgers::note_entry(&home(), entry)?;
        }
        raw_result?;
        screen_result?;
        cursor_result
    })();
    if let Some(crash) = crash {
        // It can have the same reason, such as a full disk.
        if let Err(error) = &recorded {
            let _ = writeln!(std::io::stderr(), "closing failed as well: {error}");
        }
        std::panic::resume_unwind(crash);
    }
    recorded?;
    diagnostics.restore()?;
    if diagnostics.has_output()? {
        eprintln!("{}", diagnostics.description());
    }
    result
}

/// The terminal as long as Lattice has it. The shell gets it back as it was,
/// however that ends: a panic drops this as well, and [`killed`] is for signals.
struct Screen {
    term: Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>,
    input: backdrop::Input,
    modes: Modes,
}

impl Screen {
    fn enter() -> std::io::Result<Self> {
        let modes = Modes::enter()?;
        let mut term = Terminal::new(ratatui::backend::CrosstermBackend::new(std::io::stdout()))?;
        // Last: nothing after it can fail and leave the answer to the shell.
        let input = backdrop::Input::ask(term.backend_mut())?;
        Ok(Self { term, input, modes })
    }

    fn leave(&mut self) -> [std::io::Result<()>; 3] {
        // While raw mode still keeps an answer off the screen.
        let color = self.input.part(self.term.backend_mut());
        let [raw, screen, cursor] = self.modes.leave();
        [raw, screen, cursor.and(color)]
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        if self.modes.held {
            report(self.leave());
        }
    }
}

/// What is switched on in the terminal, all of it or up to a failure.
struct Modes {
    held: bool,
}

impl Modes {
    fn enter() -> std::io::Result<Self> {
        let mut rest = Vec::new();
        leave_screen(&mut rest)?;
        execute!(rest, ratatui::crossterm::cursor::Show)?;
        killed::hold(rest);
        let modes = Self { held: true };
        terminal::enable_raw_mode()?;
        // Bracketed paste delivers a paste as one event. With mouse capture,
        // native text selection still uses the terminal's Shift escape hatch.
        execute!(
            std::io::stdout(),
            terminal::EnterAlternateScreen,
            EnableBracketedPaste,
            EnableMouseCapture,
            EnableFocusChange
        )?;
        Ok(modes)
    }

    fn leave(&mut self) -> [std::io::Result<()>; 3] {
        self.held = false;
        let restored = restore_all(|step| match step {
            Restore::Raw => terminal::disable_raw_mode(),
            Restore::Screen => leave_screen(&mut std::io::stdout()),
            Restore::Cursor => execute!(std::io::stdout(), ratatui::crossterm::cursor::Show),
        });
        killed::release();
        restored
    }
}

fn leave_screen(terminal: &mut impl Write) -> std::io::Result<()> {
    execute!(
        terminal,
        DisableFocusChange,
        DisableMouseCapture,
        DisableBracketedPaste,
        terminal::LeaveAlternateScreen
    )
}

impl Drop for Modes {
    fn drop(&mut self) {
        if self.held {
            report(self.leave());
        }
    }
}

/// Not `eprintln`: a panic of its own would hide the one that led here.
fn report(restored: [std::io::Result<()>; 3]) {
    for failure in restored.into_iter().filter_map(Result::err) {
        let _ = writeln!(std::io::stderr(), "terminal restoration failed: {failure}");
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Restore {
    Raw,
    Screen,
    Cursor,
}

fn restore_all(
    mut restore: impl FnMut(Restore) -> std::io::Result<()>,
) -> [std::io::Result<()>; 3] {
    [
        restore(Restore::Raw),
        restore(Restore::Screen),
        restore(Restore::Cursor),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In a process and a terminal of its own: both are changed as a whole.
    #[test]
    fn a_panic_gives_the_terminal_back_and_says_where_its_message_is() {
        use std::os::fd::{AsRawFd, FromRawFd};
        use std::os::unix::process::CommandExt;
        const NAME: &str = "terminal_host::lifecycle::tests::a_panic_gives_the_terminal_back_and_says_where_its_message_is";
        const CHILD: &str = "LATTICE_PANIC_TEST_DIR";
        if let Some(directory) = std::env::var_os(CHILD) {
            let _diagnostics = diagnostics::Capture::start(directory.as_ref()).unwrap();
            let screen = Screen::enter().unwrap();
            assert!(screen.modes.held && terminal::is_raw_mode_enabled().unwrap());
            panic!("synthetic panic");
        }
        let (mut master, mut slave) = (-1, -1);
        let null = std::ptr::null_mut();
        let opened =
            unsafe { libc::openpty(&mut master, &mut slave, null, null.cast(), null.cast()) };
        assert_eq!(opened, 0);
        let (mut master, slave) = unsafe {
            let own = |fd| std::fs::File::from_raw_fd(fd);
            (own(master), own(slave))
        };
        let modes = |terminal: &std::fs::File| {
            let mut modes = unsafe { std::mem::zeroed::<libc::termios>() };
            let read = unsafe { libc::tcgetattr(terminal.as_raw_fd(), &mut modes) };
            assert_eq!(read, 0);
            (modes.c_iflag, modes.c_oflag, modes.c_lflag)
        };
        let before = modes(&master);
        let directory = tempfile::tempdir().unwrap();
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", NAME, "--nocapture"])
            .env(CHILD, directory.path())
            .env("TERM", "xterm-256color")
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave);
        unsafe {
            command.pre_exec(|| match libc::setsid() {
                -1 => Err(std::io::Error::last_os_error()),
                _ => Ok(()),
            });
        }
        let mut child = command.spawn().unwrap();
        drop(command);
        let mut said = Vec::new();
        let mut bytes = [0; 4096];
        while let Ok(n @ 1..) = std::io::Read::read(&mut master, &mut bytes) {
            said.extend_from_slice(&bytes[..n]);
        }
        assert!(!child.wait().unwrap().success());
        assert_eq!(modes(&master), before);
        let said = String::from_utf8_lossy(&said);
        let (screen, shell) = said.rsplit_once("\x1b[?1049l").expect("the screen is left");
        for (on, off) in [
            ("\x1b[?1004h", "\x1b[?1004l"),
            ("\x1b[?2004h", "\x1b[?2004l"),
        ] {
            assert!(
                screen.rfind(off) > screen.rfind(on),
                "{on:?} stayed: {said:?}"
            );
        }
        let place = shell.split_once("Lattice crashed. Diagnostics saved to ");
        assert_eq!(shell.matches("Lattice crashed").count(), 1, "{shell}");
        let place = place.expect("where to look").1.lines().next().unwrap();
        let kept = std::fs::read_to_string(place.trim()).unwrap();
        assert!(kept.contains("synthetic panic"), "{kept}");
    }

    #[test]
    fn restoration_attempts_all_modes_in_order_even_when_any_subset_fails() {
        for failures in 0..8 {
            let mut seen = Vec::new();
            let results = restore_all(|step| {
                seen.push(step);
                if failures & (1 << (seen.len() - 1)) != 0 {
                    Err(std::io::Error::other(format!("{step:?}")))
                } else {
                    Ok(())
                }
            });
            assert_eq!(seen, [Restore::Raw, Restore::Screen, Restore::Cursor]);
            for (i, result) in results.into_iter().enumerate() {
                assert_eq!(result.is_err(), failures & (1 << i) != 0);
                if let Err(error) = result {
                    assert_eq!(error.to_string(), format!("{:?}", seen[i]));
                }
            }
        }
    }
}
