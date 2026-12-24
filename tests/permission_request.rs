//! A permission request in the real program, in a terminal of its own: which
//! keys count depends on when the frames are drawn and the keys are read.
#![cfg(unix)]

use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::json;

#[path = "common/person.rs"]
mod person;

use person::{Person, PATIENCE};

/// Of the card, and nowhere else
const CARD: &str = "Refuse";
const NEXT_TAB: &str = "\x1b[6;5~";
const PREVIOUS_TAB: &str = "\x1b[5;5~";
const ALLOW_ONCE: &str = "\x1b[A\x1b[A\r";

#[test]
fn a_request_is_answered_only_after_it_was_on_the_screen_for_a_second() {
    // On a busy machine the tab may not be there in time, and then the request
    // is on the screen from the beginning.
    let tried = (1..=5).any(|seconds| in_another_tab(Duration::from_secs(seconds)));
    assert!(tried, "the request never came in another tab");
}

/// A request comes while another conversation is on the screen, which gets this
/// long to open. Returns whether that was so.
fn in_another_tab(opening: Duration) -> bool {
    let home = tempfile::tempdir().unwrap();
    let project = home.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let ran = project.join("ran");
    let mut person = person(home.path(), &project);
    person.sees("Ctrl-D quit");
    person.types("/btw\r");
    person.sees("2:btw 1");
    std::thread::sleep(opening);
    person.types(&format!("{PREVIOUS_TAB}go\r{NEXT_TAB}"));
    person.sees("approval");
    std::thread::sleep(Duration::from_millis(1500));
    if person.looks().contains(CARD) {
        return false;
    }
    let switched = Instant::now();
    person.types(PREVIOUS_TAB);
    std::thread::sleep(Duration::from_millis(200));
    person.types(ALLOW_ONCE);
    // Unless this test itself was held up for so long
    if switched.elapsed() < Duration::from_secs(1) {
        // One word: a frame leaves out the blanks that were there before.
        person.sees("soon.");
        std::thread::sleep(Duration::from_millis(500));
        assert!(!ran.exists());
    }
    // Whoever has read it answers. A slow machine may need more time.
    let begun = Instant::now();
    let mut pause = Duration::from_millis(1500);
    while !ran.exists() {
        assert!(begun.elapsed() < PATIENCE, "{}", person.seen);
        std::thread::sleep(pause);
        pause += pause / 2;
        person.types(ALLOW_ONCE);
        std::thread::sleep(Duration::from_millis(500));
    }
    true
}

fn person(home: &Path, project: &Path) -> Person {
    let script = home.join("script.json");
    let run = json!({"id": "run", "tool": "Run", "arguments": {"command": "touch ran"}});
    let steps = json!({"script": [
        {"status": "ok", "toolCalls": [run]},
        {"status": "ok", "text": "done"},
    ]});
    std::fs::write(&script, steps.to_string()).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_lattice"));
    command
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("TERM", "xterm-256color")
        .env("LATTICE_ADAPTER", "scripted")
        .env("LATTICE_SCRIPTED", &script)
        .current_dir(project);
    Person::with(command, "", |_, terminal| {
        let size = libc::winsize {
            ws_row: 30,
            ws_col: 100,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let done = unsafe { libc::ioctl(terminal.as_raw_fd(), libc::TIOCSWINSZ, &size) };
        assert_eq!(done, 0);
    })
}
