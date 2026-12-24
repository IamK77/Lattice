//! A person at a terminal of their own, with the real program in it.
#![allow(dead_code)]

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

/// Bounds a wait for something that has already been caused.
pub const PATIENCE: Duration = Duration::from_secs(60);

/// Somebody at a terminal, which is the program's own.
pub struct Person {
    child: Child,
    terminal: File,
    output: mpsc::Receiver<Vec<u8>>,
    pub seen: String,
    /// What was read of it before the last answer
    read: usize,
}

/// Held while a terminal is opened or a program started: a program that takes
/// over the descriptors of another test's terminal would keep it from closing.
static DESCRIPTORS: Mutex<()> = Mutex::new(());

impl Person {
    pub fn at(command: Command) -> Self {
        Self::with(command, "", |_, _| ())
    }

    /// `typed` is there before the program starts. `streams` can send its
    /// streams elsewhere.
    pub fn with(
        mut command: Command,
        typed: &str,
        streams: impl FnOnce(&mut Command, &File),
    ) -> Self {
        let held = DESCRIPTORS
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let (mut terminal, inside) = terminal();
        terminal.write_all(typed.as_bytes()).unwrap();
        for stream in [Command::stdin, Command::stdout, Command::stderr] {
            stream(&mut command, Stdio::from(inside.try_clone().unwrap()));
        }
        streams(&mut command, &inside);
        let number = inside.as_raw_fd();
        unsafe {
            command.pre_exec(move || {
                #[allow(clippy::unnecessary_cast)]
                let own = libc::TIOCSCTTY as _;
                if libc::setsid() < 0 || libc::ioctl(number, own, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn().unwrap();
        drop(command);
        drop(inside);
        drop(held);
        let mut reader = terminal.try_clone().unwrap();
        let (tell, output) = mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = [0; 8192];
            while let Ok(read @ 1..) = reader.read(&mut bytes) {
                if tell.send(bytes[..read].to_vec()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            terminal,
            output,
            seen: String::new(),
            read: 0,
        }
    }

    #[track_caller]
    pub fn sees(&mut self, text: &str) {
        let deadline = Instant::now() + PATIENCE;
        while !self.seen[self.read..].contains(text) {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.output.recv_timeout(left) {
                Ok(bytes) => self.seen += &String::from_utf8_lossy(&bytes),
                Err(_) => panic!("no {text:?} in: {}", self.seen),
            }
        }
        self.read += self.seen[self.read..].find(text).unwrap() + text.len();
    }

    /// All that has come so far
    pub fn looks(&mut self) -> &str {
        while let Ok(bytes) = self.output.try_recv() {
            self.seen += &String::from_utf8_lossy(&bytes);
        }
        &self.seen
    }

    #[track_caller]
    pub fn answer(&mut self, question: &str, answer: &str) {
        self.sees(question);
        self.types(&format!("{answer}\n"));
    }

    pub fn types(&mut self, keys: &str) {
        self.terminal.write_all(keys.as_bytes()).unwrap();
    }

    pub fn end(&mut self) -> ExitStatus {
        let deadline = Instant::now() + PATIENCE;
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "still running: {}", self.seen);
            std::thread::sleep(Duration::from_millis(5));
        };
        while let Ok(bytes) = self.output.recv_timeout(Duration::from_millis(200)) {
            self.seen += &String::from_utf8_lossy(&bytes);
        }
        status
    }

    /// All of it on one line, however wide the terminal is
    pub fn text(&self) -> String {
        self.seen.replace("\r\n", "\n")
    }
}

impl Drop for Person {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn terminal() -> (File, File) {
    let (mut outside, mut inside) = (-1, -1);
    let none = std::ptr::null_mut();
    let opened = unsafe {
        libc::openpty(
            &mut outside,
            &mut inside,
            none,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(opened, 0);
    for number in [outside, inside] {
        assert_eq!(
            unsafe { libc::fcntl(number, libc::F_SETFD, libc::FD_CLOEXEC) },
            0
        );
    }
    unsafe { (File::from_raw_fd(outside), File::from_raw_fd(inside)) }
}
