//! The terminal that comes with macOS shows no notifications and has only a
//! bell. The system shows them for it, through a program that every Mac has.
//! That program reports success also when the person has never allowed its
//! notifications, so nobody can rely on it alone.
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

const PROGRAM: &str = "/usr/bin/osascript";
/// The text is given to the script and is no part of it: it ends with the name
/// of a directory, which can be anything.
const SCRIPT: [&str; 3] = [
    "on run argv",
    "display notification (item 1 of argv) with title \"Lattice\"",
    "end run",
];

pub(super) struct Caller {
    program: PathBuf,
    /// Nobody waits for them.
    running: Vec<Child>,
}

/// They take a tenth of a second. If so many are still there, they hang.
const MOST: usize = 4;

impl Default for Caller {
    fn default() -> Self {
        Self {
            program: PROGRAM.into(),
            running: Vec::new(),
        }
    }
}

impl Caller {
    #[cfg(test)]
    pub fn through(program: PathBuf) -> Self {
        Self {
            program,
            ..Self::default()
        }
    }

    pub fn show(&mut self, text: &str) {
        self.reap();
        if self.running.len() >= MOST {
            return;
        }
        let mut command = Command::new(&self.program);
        for line in SCRIPT {
            command.args(["-e", line]);
        }
        // It needs nothing of what this process has: no keys in variables, no
        // terminal, and not the directory of a project.
        command
            .args(["--", text])
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        self.running.extend(command.spawn());
    }

    /// Forget those that have ended.
    pub fn reap(&mut self) {
        self.running
            .retain_mut(|child| matches!(child.try_wait(), Ok(None)));
    }
}

#[cfg(test)]
#[path = "mac_tests.rs"]
mod tests;
