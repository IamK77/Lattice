//! Running git on an address that somebody else chose.

use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use super::copy::{exceeds, GoOn, Most, MOST};
use super::{failed, quoted, FetchError};

/// All that git gets of Lattice's environment: where programs are, and how to
/// reach the network. The rest can hold keys, or tell git what to run.
const PASSED_ON: &[&str] = &[
    "PATH",
    "TMPDIR",
    "DEVELOPER_DIR",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NIX_SSL_CERT_FILE",
    "GIT_SSL_CAINFO",
    "GIT_SSL_CAPATH",
    "http_proxy",
    "https_proxy",
    "HTTPS_PROXY",
    "all_proxy",
    "ALL_PROXY",
    "no_proxy",
    "NO_PROXY",
];

/// Between two looks at whether git is done
const LOOK_AGAIN: Duration = Duration::from_millis(50);

/// So many looks at the clock for one at the size
const LOOKS: usize = 4;

/// Of a clone while it is made: once as files and once in Git's own form, and
/// some more for its own. What the files are is counted when they are copied.
const WHOLE: Most = Most {
    entries: 2 * MOST.entries,
    bytes: 3 * MOST.bytes,
};

/// Clone the newest state of the repository at `url` to `into`. Both paths
/// have to be absolute; `home` is an empty folder.
pub(super) fn clone(
    url: &str,
    protocol: &str,
    into: &Path,
    home: &Path,
    go_on: GoOn,
) -> Result<(), FetchError> {
    let mut child = command(url, protocol, into, home)
        .spawn()
        .map_err(|e| failed(format!("cannot run git: {e}")))?;
    let said = listen(child.stderr.take().expect("piped"));
    let ended = watch(&mut child, into, go_on);
    if ended.is_err() {
        stop(&mut child);
    }
    if ended? {
        return Ok(());
    }
    // The pipe can stay open when git has gone
    let said = said.recv_timeout(Duration::from_secs(1));
    let said = String::from_utf8_lossy(&said.unwrap_or_default()).into_owned();
    // What the system says when the limit of a file is reached
    if said.contains("File too large") {
        return Err(failed(format!(
            "the repository has a file larger than {} MiB, or is larger than that itself",
            MOST.bytes >> 20
        )));
    }
    Err(failed(format!(
        "git clone failed: {}. Git ran without your own settings and passwords. If the \
         repository needs them, clone it yourself and give the folder",
        quoted(&said, 500)
    )))
}

fn command(url: &str, protocol: &str, into: &Path, home: &Path) -> Command {
    let mut git = Command::new("git");
    git.env_clear();
    for name in PASSED_ON {
        if let Some(value) = std::env::var_os(name) {
            git.env(name, value);
        }
    }
    git.env("HOME", home)
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ATTR_NOSYSTEM", "1")
        // Also where the server sends it on to
        .env("GIT_ALLOW_PROTOCOL", protocol)
        // It would ask at the terminal, which it shares with us
        .env("GIT_TERMINAL_PROMPT", "0");
    // Not within a repository, whose settings it would read. A relative entry
    // of `PATH` does not lead into the project either.
    git.current_dir("/");
    for setting in [
        "core.hooksPath=/dev/null",
        "core.fsmonitor=false",
        "credential.helper=",
        "gc.auto=0",
        "maintenance.auto=false",
        // Nobody watches it any more when Lattice is killed
        "http.lowSpeedLimit=1",
        "http.lowSpeedTime=60",
    ] {
        git.args(["-c", setting]);
    }
    git.args(["clone", "--quiet", "--depth=1", "--single-branch"])
        .args(["--no-tags", "--no-recurse-submodules", "--template="])
        // An address and a folder follow
        .arg("--")
        .arg(url)
        .arg(into)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // So that stopping it reaches the programs it starts
        git.process_group(0);
        let limit = limit_of_a_file();
        // Both are single system calls, as they have to be between fork and exec
        unsafe {
            git.pre_exec(move || {
                // Writing fails then, and git says so, instead of being killed
                libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
                match libc::setrlimit(libc::RLIMIT_FSIZE, &limit) {
                    0 => Ok(()),
                    _ => Err(io::Error::last_os_error()),
                }
            });
        }
    }
    git
}

/// No file can grow larger than a whole source may be. Between two looks at the
/// size, a small repository can unpack to a very large one.
#[cfg(unix)]
fn limit_of_a_file() -> libc::rlimit {
    let most = MOST.bytes as libc::rlim_t;
    let mut limit = libc::rlimit {
        rlim_cur: most,
        rlim_max: most,
    };
    let mut now = limit;
    // A limit that is lower already stays, because nobody may raise it
    if unsafe { libc::getrlimit(libc::RLIMIT_FSIZE, &mut now) } == 0 {
        limit.rlim_cur = most.min(now.rlim_cur);
        limit.rlim_max = most.min(now.rlim_max);
    }
    limit
}

/// Until git has exited; whether it was successful.
fn watch(child: &mut Child, into: &Path, go_on: GoOn) -> Result<bool, FetchError> {
    let mut looks = 0;
    loop {
        let status = child
            .try_wait()
            .map_err(|e| failed(format!("waiting on git failed: {e}")))?;
        if let Some(status) = status {
            return Ok(status.success());
        }
        go_on()?;
        looks += 1;
        if looks % LOOKS == 0 && exceeds(into, &WHOLE) {
            return Err(failed("the repository is too large"));
        }
        std::thread::sleep(LOOK_AGAIN);
    }
}

fn stop(child: &mut Child) {
    // It has not been waited for, so the number is still its own
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// The beginning of what git says. The rest is read as well, or it would wait.
fn listen(mut from: ChildStderr) -> mpsc::Receiver<Vec<u8>> {
    let (tell, said) = mpsc::channel();
    std::thread::spawn(move || {
        let mut beginning = Vec::new();
        let _ = (&mut from).take(8 << 10).read_to_end(&mut beginning);
        let _ = tell.send(beginning);
        let _ = io::copy(&mut from, &mut io::sink());
    });
    said
}
