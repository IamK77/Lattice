//! The server's process and everything it starts, from beginning to end.

use std::io;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

/// Between two looks at whether the server has left, once it was told to
const LOOK_AGAIN: Duration = Duration::from_millis(10);

/// The same while it works
const WATCH: Duration = Duration::from_millis(50);

/// For what a server wrote before it exited to be read. A pipe holds little, so
/// this only has to outlast a busy machine.
const LAST_WORDS: Duration = Duration::from_secs(1);

/// For a killed process to be gone. One that is not by then was out of reach.
const KILLED: Duration = Duration::from_secs(1);

/// Dropping it ends the server. Its input should be closed by then: that is
/// what MCP tells a local server to leave by.
pub(super) struct ServerProcess {
    child: Child,
    leave: Duration,
    ended: bool,
}

impl ServerProcess {
    /// In a process group of its own, so that the end reaches what the server
    /// started as well. A launcher such as `npx` is only the first of several.
    pub fn start(
        mut command: Command,
        leave: Duration,
    ) -> io::Result<(Self, ChildStdout, ChildStdin)> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command.spawn()?;
        let output = child.stdout.take().expect("piped output");
        let input = child.stdin.take().expect("piped input");
        let ended = false;
        Ok((
            Self {
                child,
                leave,
                ended,
            },
            output,
            input,
        ))
    }

    /// Completes when the server has exited and its last words had time to
    /// arrive. Its output says nothing about that: a process it started may
    /// hold it open.
    pub async fn gone(&mut self) {
        while !self.has_left() {
            tokio::time::sleep(WATCH).await;
        }
        tokio::time::sleep(LAST_WORDS).await;
    }

    /// The time for each step of the end from now on. With none, the server is
    /// killed here and not after the connection to it has been cleaned up.
    pub fn allow(&mut self, time: Duration) {
        self.leave = time;
        if time.is_zero() {
            self.kill();
        }
    }

    /// Ends the server, in no more than twice the time it is allowed and one
    /// second, and says if it could not be ended.
    pub fn end(&mut self) -> Option<String> {
        self.ended = true;
        if !within(self.leave, || self.has_left()) {
            self.ask_to_leave();
            within(self.leave, || self.has_left());
        }
        // Also when the server has left: what it started may not have
        self.kill();
        self.collect()
    }

    /// Bounded, because a process can put itself out of reach, for example by
    /// becoming another user's. Then it stays, and this says so.
    fn collect(&mut self) -> Option<String> {
        let collected = within(KILLED, || !matches!(self.child.try_wait(), Ok(None)));
        let id = self.child.id();
        (!collected).then(|| {
            format!("process {id} of the MCP server could not be ended and is still running")
        })
    }

    /// Looks without collecting the process. Until it is collected, its number
    /// names this process and its group, and no other.
    #[cfg(unix)]
    pub fn has_left(&mut self) -> bool {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let options = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        let looked = unsafe {
            libc::waitid(
                libc::P_PID,
                self.child.id() as libc::id_t,
                &mut info,
                options,
            )
        };
        looked == 0 && info.si_signo != 0
    }

    #[cfg(not(unix))]
    pub fn has_left(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }

    fn ask_to_leave(&self) {
        #[cfg(unix)]
        self.signal(libc::SIGTERM);
    }

    fn kill(&mut self) {
        #[cfg(unix)]
        self.signal(libc::SIGKILL);
        #[cfg(not(unix))]
        let _ = self.child.kill();
    }

    /// To the group, and to the server itself if it has moved to another one.
    #[cfg(unix)]
    fn signal(&self, signal: libc::c_int) {
        let id = self.child.id() as i32;
        unsafe {
            libc::kill(-id, signal);
            if libc::getpgid(id) != id {
                libc::kill(id, signal);
            }
        }
    }
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        if !self.ended {
            if let Some(left) = self.end() {
                eprintln!("{left}");
            }
        }
    }
}

/// Whether it became true in this time. Looks at least once.
fn within(time: Duration, mut it_is_so: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + time;
    loop {
        if it_is_so() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(LOOK_AGAIN);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sleeping() -> (ServerProcess, ChildStdout, ChildStdin) {
        let mut command = Command::new("/bin/sleep");
        command.arg("600");
        ServerProcess::start(command, Duration::from_secs(30)).unwrap()
    }

    #[test]
    fn with_no_time_at_all_it_is_killed_before_anything_else_is_cleaned_up() {
        let (mut server, _output, _input) = sleeping();
        assert!(!server.has_left());
        server.allow(Duration::ZERO);
        // Killed already, though it still exists and its input is still open
        assert!(within(Duration::from_secs(30), || server.has_left()));
    }

    #[test]
    fn a_process_that_does_not_go_away_is_named_and_not_waited_for() {
        let (mut server, _output, _input) = sleeping();
        // As if the kill had not reached it
        let left = server.collect().expect("it is still running");
        assert!(left.contains(&server.child.id().to_string()), "{left}");
        server.allow(Duration::ZERO);
        assert_eq!(server.end(), None);
    }

    #[test]
    fn last_words_have_time_to_arrive() {
        let (mut server, _output, _input) =
            ServerProcess::start(Command::new("true"), Duration::ZERO).unwrap();
        assert!(within(Duration::from_secs(30), || server.has_left()));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let since = Instant::now();
        runtime.block_on(server.gone());
        assert!(since.elapsed() >= Duration::from_millis(500));
    }
}
