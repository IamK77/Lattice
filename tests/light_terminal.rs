//! What the real program asks of its terminal, and how it leaves it: the color
//! of the background, and which window is in use. The terminal is a private one
//! that answers, or does not.
#![cfg(unix)]

use std::{
    fs::File,
    io::{Read, Write},
    num::NonZeroU16,
    os::fd::{AsRawFd, FromRawFd},
    os::unix::process::{CommandExt, ExitStatusExt},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

const QUESTION: &[u8] = b"\x1b]11;?\x07";
const WHITE: &str = "\x1b]11;rgb:ffff/ffff/ffff\x07";
const BLACK: &str = "\x1b]11;rgb:0000/0000/0000\x1b\\";
const BACKDROP: vt100::Color = vt100::Color::Rgb(11, 13, 19);
const ROWS: u16 = 24;
const COLS: u16 = 80;

struct Terminal {
    child: Child,
    keyboard: File,
    output: mpsc::Receiver<Vec<u8>>,
    bytes: Vec<u8>,
    parser: vt100::Parser,
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Terminal {
    /// Start Lattice and wait for its question.
    fn asked(home: &std::path::Path) -> Self {
        let mut terminal = Self::started(home, &[]);
        terminal.wait("the question", |t| t.wrote(QUESTION));
        terminal
    }

    fn started(home: &std::path::Path, variables: &[(&str, &str)]) -> Self {
        let (mut master, mut slave) = (-1, -1);
        let mut size = libc::winsize {
            ws_row: ROWS,
            ws_col: COLS,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::addr_of_mut!(size),
                )
            },
            0
        );
        let keyboard = unsafe { File::from_raw_fd(master) };
        let slave = unsafe { File::from_raw_fd(slave) };
        let mut command = Command::new(env!("CARGO_BIN_EXE_lattice"));
        command
            .env_clear()
            .env("HOME", home)
            .env("PATH", "/usr/bin:/bin")
            .env("TERM", "xterm-256color")
            .env("LATTICE_ADAPTER", "scripted")
            .env("LATTICE_OVERLAY", "")
            .envs(variables.iter().copied())
            .current_dir(home)
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave));
        unsafe {
            command.pre_exec(|| {
                // The ioctl request type differs between Unix targets.
                #[allow(clippy::unnecessary_cast)]
                let request = libc::TIOCSCTTY as _;
                if libc::setsid() < 0 || libc::ioctl(0, request, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn().unwrap();
        drop(command);
        let mut reader = keyboard.try_clone().unwrap();
        let (tx, output) = mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = [0; 8192];
            while let Ok(n) = reader.read(&mut bytes) {
                if n == 0 || tx.send(bytes[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let nonzero = |n| NonZeroU16::new(n).unwrap();
        Self {
            child,
            keyboard,
            output,
            bytes: vec![],
            parser: vt100::Parser::new(nonzero(ROWS), nonzero(COLS), 0),
        }
    }

    fn wait(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !done(self) {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok(next) = self.output.recv_timeout(left) else {
                panic!("no {what} on the screen:\n{}", self.text());
            };
            self.bytes.extend_from_slice(&next);
            self.parser.process(&next);
        }
    }

    fn wrote(&self, bytes: &[u8]) -> bool {
        self.bytes.windows(bytes.len()).any(|w| w == bytes)
    }

    fn text(&self) -> String {
        self.parser.screen().contents()
    }

    fn send(&mut self, keys: &str) {
        self.keyboard.write_all(keys.as_bytes()).unwrap();
    }

    /// How many cells have the terminal's own background. The second half of a
    /// wide character is covered by the first.
    fn bare_cells(&self) -> usize {
        let screen = self.parser.screen();
        (0..ROWS)
            .flat_map(|row| (0..COLS).map(move |col| screen.cell(row, col).unwrap()))
            .filter(|cell| !cell.is_wide_continuation() && cell.bgcolor() == vt100::Color::Default)
            .count()
    }

    /// Whether the terminal handles lines and shows what is typed, as a shell
    /// expects it.
    fn is_cooked(&self) -> bool {
        let mut now = unsafe { std::mem::zeroed::<libc::termios>() };
        let read = unsafe { libc::tcgetattr(self.keyboard.as_raw_fd(), &mut now) };
        assert_eq!(read, 0);
        let cooked = libc::ICANON | libc::ECHO;
        now.c_lflag & cooked == cooked
    }

    fn quit(mut self) -> Vec<u8> {
        self.send("\x04");
        self.wait("end of the interface", |t| t.wrote(b"\x1b[?1049l"));
        assert!(self.child.wait().unwrap().success());
        while let Ok(next) = self.output.recv() {
            self.bytes.extend_from_slice(&next);
        }
        std::mem::take(&mut self.bytes)
    }
}

fn holds(bytes: &[u8], text: &str) -> bool {
    String::from_utf8_lossy(bytes).contains(text)
}

/// The input line, where a stray answer would show.
fn typed(terminal: &Terminal) -> String {
    let text = terminal.text();
    let line = text.lines().find(|line| line.starts_with(" ❯ "));
    line.unwrap_or_default().trim_end().to_string()
}

fn startup_recorded(home: &std::path::Path) -> bool {
    let files = |dir: &std::path::Path| std::fs::read_dir(dir).into_iter().flatten().flatten();
    files(&home.join(".lattice/ledgers"))
        .flat_map(|ledger| files(&ledger.path()).chain([ledger]))
        .filter_map(|file| std::fs::read_to_string(file.path()).ok())
        .any(|text| text.contains(lattice::components::silent_ui::STARTUP_COST))
}

#[test]
fn a_light_terminal_gets_the_backdrop_and_its_cursor_color_back() {
    let home = tempfile::tempdir().unwrap();
    let mut terminal = Terminal::asked(home.path());
    // Both sides of the answer belong to the person.
    terminal.send(&format!("be{WHITE}fore"));
    terminal.wait("typed text", |t| typed(t) == " ❯ before");
    assert_eq!(terminal.bare_cells(), 0, "{}", terminal.text());
    assert!(terminal.wrote(b"\x1b]12;#cbcfd8\x1b\\"));
    let bytes = terminal.quit();
    assert!(holds(&bytes, "\x1b]112\x1b\\"), "the cursor stayed light");
}

#[test]
fn a_dark_terminal_keeps_its_own_background() {
    let home = tempfile::tempdir().unwrap();
    let mut terminal = Terminal::asked(home.path());
    terminal.send(&format!("be{BLACK}fore"));
    terminal.wait("typed text", |t| typed(t) == " ❯ before");
    assert!(terminal.bare_cells() > 0);
    let bytes = terminal.quit();
    for sent in ["48;2;11;13;19", "\x1b]12;", "\x1b]112"] {
        assert!(!holds(&bytes, sent), "{sent:?}");
    }
}

/// The text has the terminal's own color then, which suits its background.
#[test]
fn without_colors_nothing_is_asked() {
    let home = tempfile::tempdir().unwrap();
    let mut terminal = Terminal::started(home.path(), &[("NO_COLOR", "1")]);
    terminal.wait("the input line", |t| typed(t) == " ❯");
    terminal.send("before");
    terminal.wait("typed text", |t| typed(t) == " ❯ before");
    let bytes = terminal.quit();
    assert!(!bytes.windows(QUESTION.len()).any(|sent| sent == QUESTION));
}

#[test]
fn an_answer_that_comes_late_is_used_and_never_typed() {
    let home = tempfile::tempdir().unwrap();
    let mut terminal = Terminal::asked(home.path());
    // Once the start is on record, nothing but the answer makes it draw.
    let mut line = String::from(" ❯ ");
    while !startup_recorded(home.path()) || line.len() < 10 {
        terminal.send("x");
        line.push('x');
        terminal.wait("typed text", |t| typed(t) == line);
    }
    assert!(terminal.bare_cells() > 0, "there was no answer yet");
    terminal.send(WHITE);
    terminal.wait("backdrop", |t| t.bare_cells() == 0);
    terminal.send("yz");
    line.push_str("yz");
    terminal.wait("typed text", |t| typed(t) == line);
    let at = terminal.parser.screen().cell(0, 0).unwrap().bgcolor();
    assert_eq!(at, BACKDROP);
    terminal.quit();
}

/// A model service that refuses every request, each when the test says so.
struct Refusing(std::net::TcpListener);

impl Refusing {
    fn asked(&self) -> impl FnOnce() {
        let (mut stream, _) = self.0.accept().unwrap();
        let mut head = Vec::new();
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        let head = String::from_utf8_lossy(&head).to_lowercase();
        let length = head.split("content-length:").nth(1).unwrap();
        let length = length.lines().next().unwrap().trim().parse().unwrap();
        stream.read_exact(&mut vec![0; length]).unwrap();
        move || {
            let body = r#"{"error":{"message":"no such key"}}"#;
            let length = body.len();
            write!(
                stream,
                "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\n\
                 Content-Length: {length}\r\nConnection: close\r\n\r\n{body}"
            )
            .unwrap();
        }
    }
}

#[test]
fn a_turn_that_ends_while_another_window_is_in_use_calls_once() {
    const CALL: &str = "\x1b]9;Lattice stopped with an error";
    let home = tempfile::tempdir().unwrap();
    let service = Refusing(std::net::TcpListener::bind("127.0.0.1:0").unwrap());
    let address = format!("http://{}", service.0.local_addr().unwrap());
    let mut terminal = Terminal::started(
        home.path(),
        &[
            ("TERM_PROGRAM", "ghostty"),
            ("LATTICE_ADAPTER", "openai"),
            ("LATTICE_MODEL", "example-model"),
            ("LATTICE_BASE_URL", &address),
            ("LATTICE_API_KEY_ENV", "EXAMPLE_KEY"),
            ("EXAMPLE_KEY", "synthetic"),
        ],
    );
    terminal.wait("the question", |t| t.wrote(QUESTION));

    // In front of the person.
    terminal.send("one\r");
    service.asked()();
    terminal.wait("the end of the turn", |t| t.text().contains("Failed ("));
    assert!(!holds(&terminal.bytes, CALL));

    terminal.send("two\r");
    let refuse = service.asked();
    // What comes after the report shows that the report has been read.
    terminal.send(&format!("\x1b[O{WHITE}"));
    terminal.wait("backdrop", |t| t.bare_cells() == 0);
    refuse();
    terminal.wait("call", |t| t.wrote(CALL.as_bytes()));
    let bytes = terminal.quit();
    assert_eq!(String::from_utf8_lossy(&bytes).matches(CALL).count(), 1);
}

/// Which window is in use decides whether a turn that ends calls anybody.
#[test]
fn the_terminal_reports_its_focus_only_while_lattice_runs() {
    let home = tempfile::tempdir().unwrap();
    let mut terminal = Terminal::asked(home.path());
    assert!(terminal.wrote(b"\x1b[?1004h"));
    terminal.send("be\x1b[O\x1b[Ifore");
    terminal.wait("typed text", |t| typed(t) == " ❯ before");
    let bytes = String::from_utf8_lossy(&terminal.quit()).into_owned();
    let last = |sent: &str| bytes.rfind(sent).unwrap();
    assert!(last("\x1b[?1004l") > last("\x1b[?1004h"));
    assert!(last("\x1b[?1004l") < last("\x1b[?1049l"));
}

/// This works without the interface, which could be stuck.
#[test]
fn a_signal_ends_lattice_and_gives_the_terminal_back() {
    for signal in [libc::SIGTERM, libc::SIGHUP] {
        let home = tempfile::tempdir().unwrap();
        let mut terminal = Terminal::asked(home.path());
        terminal.send(WHITE);
        terminal.wait("backdrop", |t| t.bare_cells() == 0);
        assert!(!terminal.is_cooked());
        assert_eq!(unsafe { libc::kill(terminal.child.id() as i32, signal) }, 0);
        let status = terminal.child.wait().unwrap();
        assert_eq!(status.signal(), Some(signal), "the shell learns the reason");
        assert!(terminal.is_cooked());
        while let Ok(next) = terminal.output.recv() {
            terminal.bytes.extend_from_slice(&next);
        }
        let bytes = String::from_utf8_lossy(&terminal.bytes);
        // The cursor color, the reports of the focus, the mouse and of pastes,
        // and the screen.
        for (on, off) in [
            ("\x1b]12;#", "\x1b]112\x1b\\"),
            ("\x1b[?1004h", "\x1b[?1004l"),
            ("\x1b[?1000h", "\x1b[?1000l"),
            ("\x1b[?2004h", "\x1b[?2004l"),
            ("\x1b[?1049h", "\x1b[?1049l"),
        ] {
            let last = |sent: &str| bytes.rfind(sent).unwrap_or_else(|| panic!("no {sent:?}"));
            assert!(last(off) > last(on), "{signal}: {on:?} stayed");
        }
    }
}
