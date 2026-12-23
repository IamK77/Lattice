#![cfg(unix)]
use super::*;
use std::io::{BufRead, BufReader, Write};
use std::process::Command;

/// Starts `script`, waits for its first line, and for the shell to end.
fn finished(script: &str) -> Child {
    let mut child = super::super::spawn(script, std::path::Path::new("."), true).unwrap();
    let mut line = String::new();
    let stdout = child.stdout.take().unwrap();
    BufReader::new(stdout).read_line(&mut line).unwrap();
    while ended(&mut child).unwrap().is_none() {
        std::thread::yield_now();
    }
    child
}

#[test]
fn an_ending_is_seen_without_reaping_the_command() {
    for (script, code) in [
        ("echo; exit 7", 7),
        ("echo; kill -9 $$", -1),
        ("echo", 0),
        ("echo; exec perl -e 'exit -1'", 255),
    ] {
        let mut child = finished(script);
        assert_eq!(ended(&mut child).unwrap(), Some(code), "{script}");
        assert_eq!(ended(&mut child).unwrap(), Some(code), "and again");
        child.wait().unwrap();
    }
}

#[test]
fn a_process_is_found_in_its_group_whatever_its_name_is() {
    let line = |name: &[u8], state: &str| {
        [b"12 (", name, format!(") {state} 1 77 77 0 -1").as_bytes()].concat()
    };
    for name in [
        &b"sleep"[..],
        b"a) S 1 5 (b",
        b"",
        b"my\xe6\x9c\x8d\xe5\x8a",
    ] {
        assert!(imp::runs_in_group(&line(name, "S"), 77), "{name:?}");
        assert!(!imp::runs_in_group(&line(name, "S"), 7), "{name:?}");
        assert!(!imp::runs_in_group(&line(name, "Z"), 77), "{name:?}");
    }
    assert!(!imp::runs_in_group(b"", 77));
}

#[test]
fn a_command_is_kept_while_something_of_it_runs_and_no_longer() {
    let directory = tempfile::tempdir().unwrap();
    let pipe = directory.path().join("hold");
    let made = Command::new("mkfifo").arg(&pipe).status().unwrap();
    assert!(made.success());
    let mut both = std::fs::OpenOptions::new();
    let mut hold = both.read(true).write(true).open(&pipe).unwrap();
    let held = format!("read -r _ <'{}' & echo", pipe.display());

    let mut leftovers = Leftovers::default();
    leftovers.keep(finished("echo"));
    assert!(leftovers.0.is_empty());
    let server = finished(&held);
    let group = server.id();
    leftovers.keep(server);
    leftovers.keep(finished("echo"));
    assert_eq!(leftovers.0.len(), 1);
    assert_eq!(leftovers.0[0].id(), group);

    // It ends by itself. Its number is free again only once it is forgotten.
    hold.write_all(b"go\n").unwrap();
    while imp::others_in_group(group) {
        std::thread::yield_now();
    }
    assert_eq!(ended(&mut leftovers.0[0]).unwrap(), Some(0));
    leftovers.keep(finished("echo"));
    assert!(leftovers.0.is_empty());
}

/// A program that asks on the terminal itself would wait for a person, or be
/// stopped for good for asking from the background. A session of its own has no
/// terminal.
#[test]
fn an_unattended_command_has_no_terminal_to_ask_on() {
    for (unattended, own) in [(true, true), (false, false)] {
        let mut child =
            super::super::spawn("sleep 600", std::path::Path::new("."), unattended).unwrap();
        let pid = child.id() as i32;
        let (session, group) = unsafe { (libc::getsid(pid), libc::getpgid(pid)) };
        super::super::kill_group(&mut child);
        assert_eq!(session == pid, own, "session");
        assert_eq!(group, pid, "it is a group of its own in any case");
    }
}
