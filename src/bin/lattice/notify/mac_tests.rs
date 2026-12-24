//! No test here shows a notification.
use super::super::{News, Watch, Way};
use super::*;
use std::path::Path;
use std::time::Instant;

const MAC: Way = Way::Mac {
    reports_focus: true,
};

/// A program that writes down how it was started. Another process puts it
/// there: a file that this one has open for writing cannot be run.
fn witness(directory: &Path) -> PathBuf {
    let program = directory.join("witness");
    let made = Command::new("/bin/sh")
        .args([
            "-c",
            r#"printf '%s\n' "$2" > "$1" && /bin/chmod +x "$1""#,
            "sh",
        ])
        .arg(&program)
        .arg(format!(
            "#!/bin/sh\ncd -P . && printf '%s\\n' \"$PWD\" \"$@\" > '{0}/started'\n\
             /usr/bin/env > '{0}/env'\n/bin/cat > '{0}/input'",
            directory.display()
        ))
        .status();
    assert!(made.unwrap().success());
    program
}

fn done(caller: &mut Caller) {
    for child in &mut caller.running {
        child.wait().unwrap();
    }
}

#[test]
fn the_text_is_an_argument_and_nothing_else_goes_along() {
    let directory = tempfile::tempdir().unwrap();
    let mut caller = Caller::through(witness(directory.path()));
    let text = "Lattice finished — a\" & (do shell script \"x\") & \"";
    caller.show(text);
    done(&mut caller);
    let read = |name: &str| std::fs::read_to_string(directory.path().join(name)).unwrap();
    let started = read("started");
    let mut expected = vec!["/"];
    for line in SCRIPT {
        expected.extend(["-e", line]);
    }
    expected.extend(["--", text]);
    assert_eq!(started.lines().collect::<Vec<_>>(), expected);
    assert!(SCRIPT.iter().all(|line| !line.contains("finished")));
    // The shell that runs the witness sets these by itself.
    let own = ["PWD", "OLDPWD", "SHLVL", "_"];
    for line in read("env").lines() {
        let name = line.split('=').next().unwrap();
        assert!(own.contains(&name), "{line}");
    }
    assert_eq!(read("input"), "");
    caller.reap();
    assert!(caller.running.is_empty(), "it is not kept");
}

/// The system says nothing when it shows nothing.
#[test]
fn the_bell_rings_as_well() {
    let directory = tempfile::tempdir().unwrap();
    let mut watch = Watch::new(MAC, Instant::now());
    for (program, starts) in [
        (witness(directory.path()), 1),
        ("/nowhere/osascript".into(), 0),
    ] {
        watch.mac = Caller::through(program);
        let mut out = Vec::new();
        watch.tell(News::Asks, "/shop", &mut out).unwrap();
        assert_eq!(out, b"\x07");
        assert_eq!(watch.mac.running.len(), starts);
        done(&mut watch.mac);
    }
}

#[test]
fn programs_that_hang_do_not_pile_up() {
    let mut caller = Caller::through("/nowhere/osascript".into());
    let hanging = || {
        let mut sleep = Command::new("/bin/sleep");
        sleep.arg("600").stdin(Stdio::null());
        sleep.stdout(Stdio::null()).stderr(Stdio::null());
        sleep.spawn().unwrap()
    };
    caller.running = std::iter::repeat_with(hanging).take(MOST).collect();
    let directory = tempfile::tempdir().unwrap();
    caller.program = witness(directory.path());
    caller.show("Lattice finished");
    let running = caller.running.len();
    for child in &mut caller.running {
        let _ = child.kill();
        child.wait().unwrap();
    }
    assert_eq!(running, MOST);
    caller.show("Lattice finished");
    assert_eq!(caller.running.len(), 1);
    done(&mut caller);
}

/// With the program of the system, which gives the text back instead.
#[cfg(target_os = "macos")]
#[test]
fn the_script_is_one_and_gets_the_text_as_it_is() {
    let directory = tempfile::tempdir().unwrap();
    let mut compile = Command::new("/usr/bin/osacompile");
    compile.arg("-o").arg(directory.path().join("x.scpt"));
    for line in SCRIPT {
        compile.args(["-e", line]);
    }
    assert!(compile.env_clear().status().unwrap().success());
    for text in ["Lattice finished — 商店", "a\"b' & \\c", "-e", "--"] {
        let mut echo = Command::new(PROGRAM);
        for line in [SCRIPT[0], "return item 1 of argv", SCRIPT[2]] {
            echo.args(["-e", line]);
        }
        let echo = echo.args(["--", text]).env_clear().output().unwrap();
        assert_eq!(String::from_utf8_lossy(&echo.stdout), format!("{text}\n"));
    }
}
