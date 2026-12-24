//! What finished commands left running: `server &` outlives the shell that
//! started it, in the process group the command was given.
//!
//! A later command may well use it, so it stays for as long as the run does.
//! A process that moved to a group of its own is out of reach, here as for an
//! interrupt.

use std::io;
use std::process::Child;

#[cfg(test)]
#[path = "leftovers/tests.rs"]
mod tests;

/// Commands that have ended while something they started goes on. They are not
/// reaped until that is over or stopped: as long as the system still keeps a
/// command, it gives the number of its group to nobody else.
#[derive(Default)]
pub(super) struct Leftovers(Vec<Child>);

impl Leftovers {
    /// Take a command that has [`ended`], and let go of those of which nothing
    /// is left.
    pub fn keep(&mut self, command: Child) {
        self.0.push(command);
        self.0.retain_mut(|command| {
            let left = imp::others_in_group(command.id());
            if !left {
                let _ = command.wait();
            }
            left
        });
    }
}

impl Drop for Leftovers {
    fn drop(&mut self) {
        for command in &mut self.0 {
            super::kill_group(command);
        }
    }
}

/// The exit code of a command that has ended, -1 if a signal ended it. Unlike
/// `try_wait`, this does not reap it.
pub(super) fn ended(command: &mut Child) -> io::Result<Option<i32>> {
    imp::ended(command)
}

#[cfg(unix)]
mod imp {
    use super::*;

    pub fn ended(command: &mut Child) -> io::Result<Option<i32>> {
        let look = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        // SAFETY: `info` is plain data that the call fills in, or leaves zeroed
        // when there is nothing to tell yet
        let (looked, info) = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            let looked = libc::waitid(libc::P_PID, command.id() as _, &mut info, look);
            (looked, info)
        };
        if looked != 0 {
            let error = io::Error::last_os_error();
            return match error.kind() {
                io::ErrorKind::Interrupted => Ok(None),
                _ => Err(error),
            };
        }
        // SAFETY: both fields are valid for a child's change of state, and zero
        // where there was none
        let (child, status) = unsafe { (info.si_pid(), info.si_status()) };
        Ok((child != 0).then_some(match info.si_code {
            // macOS tells more of it here than `wait` does
            libc::CLD_EXITED => status & 0xff,
            _ => -1,
        }))
    }

    /// Whether anything is running in the group of a command that has ended.
    #[cfg(not(target_os = "linux"))]
    pub fn others_in_group(group: u32) -> bool {
        // An ended command that was not reaped does not count here
        i32::try_from(group).is_ok_and(|group| unsafe { libc::kill(-group, 0) } == 0)
    }

    /// Whether anything is running in the group of a command that has ended.
    /// `kill` would count the ended command itself on Linux.
    #[cfg(target_os = "linux")]
    pub fn others_in_group(group: u32) -> bool {
        let Ok(processes) = std::fs::read_dir("/proc") else {
            return true; // unknown, so it is stopped at the end
        };
        processes.flatten().any(|process| {
            let stat = std::fs::read(process.path().join("stat")).unwrap_or_default();
            runs_in_group(&stat, group)
        })
    }

    /// What `/proc/<pid>/stat` says: `pid (name) state parent group …`. A name
    /// may hold anything, and is cut where it is too long, also inside a letter.
    #[cfg(any(target_os = "linux", test))]
    pub fn runs_in_group(stat: &[u8], group: u32) -> bool {
        let stat = String::from_utf8_lossy(stat);
        let mut fields = stat
            .rsplit_once(')')
            .map_or("", |(_, rest)| rest)
            .split_ascii_whitespace();
        let running = fields
            .next()
            .is_some_and(|state| !matches!(state, "Z" | "X"));
        running && fields.nth(1).and_then(|number| number.parse().ok()) == Some(group)
    }
}

#[cfg(not(unix))]
mod imp {
    use super::*;

    pub fn ended(command: &mut Child) -> io::Result<Option<i32>> {
        let status = command.try_wait()?;
        Ok(status.map(|status| status.code().unwrap_or(-1)))
    }

    pub fn others_in_group(_: u32) -> bool {
        false
    }
}
