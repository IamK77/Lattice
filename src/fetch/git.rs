//! Running git on an address that somebody else chose.

use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use super::copy::{exceeds, GoOn, Most, MOST};
use super::public::{Route, PROXIES};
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
    file: MOST.file,
};

/// How git is run. All paths are absolute, and `home` is an empty folder.
pub(super) struct Git<'a> {
    pub protocol: &'a str,
    pub home: &'a Path,
    /// Only for an address that has to be on the public network
    pub route: Option<&'a Route>,
    pub go_on: GoOn<'a>,
}

impl Git<'_> {
    /// Clone one state of the repository at `url` to `into`: the one that
    /// `reference` names, or the newest. Gives its commit.
    pub fn clone(
        &self,
        url: &str,
        reference: Option<&str>,
        into: &Path,
    ) -> Result<String, FetchError> {
        let whole = |hash: &&str| {
            [40, 64].contains(&hash.len()) && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
        };
        match reference {
            None => self.run("clone", &CLONE, &[url.as_ref(), into.as_ref()], into)?,
            // The name of a branch or a tag goes along, a commit does not
            Some(commit) if whole(&commit) => {
                self.run("init", &["--quiet", "--template="], &[into.as_ref()], into)?;
                let fetch = [
                    "--quiet",
                    "--depth=1",
                    "--no-tags",
                    "--no-recurse-submodules",
                ];
                self.run_in(into, "fetch", &fetch, &[url.as_ref(), commit.as_ref()])?;
                let checkout = ["--quiet", "--detach", "FETCH_HEAD"];
                self.run_in(into, "checkout", &checkout, &[])?;
            }
            Some(name) if is_name(name) => {
                let name = format!("--branch={name}");
                let mut options = CLONE.to_vec();
                options.push(&name);
                self.run("clone", &options, &[url.as_ref(), into.as_ref()], into)?;
            }
            Some(_) => return Err(failed("that is no name of a branch, a tag or a commit")),
        }
        let said = self.run_in(into, "rev-parse", &["--verify", "HEAD"], &[])?;
        let commit = String::from_utf8_lossy(&said).trim().to_string();
        match whole(&commit.as_str()) {
            true => Ok(commit),
            false => Err(failed("the repository does not say which commit this is")),
        }
    }

    /// Run git in the clone at `folder`.
    fn run_in(
        &self,
        folder: &Path,
        what: &str,
        options: &[&str],
        places: &[&OsStr],
    ) -> Result<Vec<u8>, FetchError> {
        let mut git = self.command();
        git.arg("-C").arg(folder);
        self.finish(git, what, options, places, folder)
    }

    /// `into` is the folder that is filled, whose size is watched.
    fn run(
        &self,
        what: &str,
        options: &[&str],
        places: &[&OsStr],
        into: &Path,
    ) -> Result<(), FetchError> {
        self.finish(self.command(), what, options, places, into)
            .map(drop)
    }

    fn finish(
        &self,
        mut git: Command,
        what: &str,
        options: &[&str],
        places: &[&OsStr],
        into: &Path,
    ) -> Result<Vec<u8>, FetchError> {
        git.arg(what).args(options);
        if !places.is_empty() {
            git.arg("--").args(places);
        }
        let mut child = git
            .spawn()
            .map_err(|e| failed(format!("cannot run git: {e}")))?;
        let said = listen(child.stderr.take().expect("piped"));
        let answer = listen(child.stdout.take().expect("piped"));
        let ended = watch(&mut child, into, self.go_on);
        if ended.is_err() {
            stop(&mut child);
        }
        // A pipe can stay open when git has gone
        let last = Duration::from_secs(1);
        if ended? {
            return Ok(answer.recv_timeout(last).unwrap_or_default());
        }
        let said = said.recv_timeout(last).unwrap_or_default();
        let said = String::from_utf8_lossy(&said).into_owned();
        // What the system says when the limit of a file is reached
        if said.contains("File too large") {
            return Err(failed(format!(
                "the repository has a file larger than {} MiB, or is larger than that itself",
                MOST.bytes >> 20
            )));
        }
        Err(failed(format!(
            "git {what} failed: {}. Git ran without your own settings and passwords. If the \
             repository needs them, clone it yourself and give the folder",
            quoted(&said, 500)
        )))
    }

    fn command(&self) -> Command {
        let mut git = Command::new("git");
        git.env_clear();
        git.envs(passed_on(self.route.is_some(), |name| {
            std::env::var_os(name)
        }));
        git.env("HOME", self.home)
            .env("LC_ALL", "C")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_ATTR_NOSYSTEM", "1")
            // Also where the server sends it on to
            .env("GIT_ALLOW_PROTOCOL", self.protocol)
            // It would ask at the terminal, which it shares with us
            .env("GIT_TERMINAL_PROMPT", "0");
        // Not within a repository, whose settings it would read. A relative
        // entry of `PATH` does not lead into the project either.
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
        if let Some(route) = self.route {
            // Nobody has looked at where that would lead
            git.args(["-c", "http.followRedirects=false"]);
            if let Route::Direct(addresses) = route {
                git.arg("-c")
                    .arg(format!("http.curloptResolve={addresses}"));
            }
        }
        git.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // So that stopping it reaches the programs it starts
            git.process_group(0);
            let limit = limit_of_a_file();
            // Both are single system calls, as they have to be between fork
            // and exec
            unsafe {
                git.pre_exec(move || {
                    // Writing fails then, and git says so, instead of being
                    // killed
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
}

/// What git gets of our environment. If it has to stay on its route, it gets
/// nothing that leads around the proxy, to an address of its own choice: no
/// list of exceptions, and no empty name of a proxy, which hides another one.
fn passed_on(
    has_route: bool,
    variable: impl Fn(&str) -> Option<OsString>,
) -> Vec<(&'static str, OsString)> {
    let is_kept = |name: &str, value: &OsString| {
        let leads_around = ["no_proxy", "NO_PROXY"].contains(&name)
            || (PROXIES.contains(&name) && value.is_empty());
        !(has_route && leads_around)
    };
    let all = PASSED_ON.iter().map(|name| (*name, variable(name)));
    all.filter_map(|(name, value)| Some((name, value.filter(|value| is_kept(name, value))?)))
        .collect()
}

/// What git says about its version.
pub(super) fn version(go_on: GoOn) -> Result<String, FetchError> {
    // It needs no folder for that, and there is none that would be watched
    let nowhere = Path::new("/dev/null");
    let git = Git {
        protocol: "none",
        home: nowhere,
        route: None,
        go_on,
    };
    let said = git.finish(git.command(), "version", &[], &[], nowhere)?;
    Ok(String::from_utf8_lossy(&said).into_owned())
}

const CLONE: [&str; 6] = [
    "--quiet",
    "--depth=1",
    "--single-branch",
    "--no-tags",
    "--no-recurse-submodules",
    "--template=",
];

/// Whether this can be a branch or a tag, and is nothing else to git.
fn is_name(name: &str) -> bool {
    let known = |c: char| c.is_alphanumeric() || "_./-+#@".contains(c);
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with(['-', '+', '.', '/'])
        && !name.contains("..")
        && !name.contains("@{")
        && name.chars().all(known)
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
            return Err(failed(
                "the repository is too large to get here. Clone it yourself and give the folder",
            ));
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
fn listen(mut from: impl Read + Send + 'static) -> mpsc::Receiver<Vec<u8>> {
    let (tell, said) = mpsc::channel();
    std::thread::spawn(move || {
        let mut beginning = Vec::new();
        let _ = (&mut from).take(8 << 10).read_to_end(&mut beginning);
        let _ = tell.send(beginning);
        let _ = io::copy(&mut from, &mut io::sink());
    });
    said
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_its_route_git_gets_nothing_that_leads_around_the_proxy() {
        let set = |name: &str| match name {
            "https_proxy" => Some(OsString::new()),
            "HTTPS_PROXY" => Some("http://p".into()),
            "no_proxy" | "NO_PROXY" => Some("example.com".into()),
            "PATH" => Some("/bin".into()),
            _ => None,
        };
        let names = |has_route| -> Vec<_> {
            let all = passed_on(has_route, set).into_iter();
            all.map(|(name, _)| name).collect()
        };
        assert_eq!(names(true), ["PATH", "HTTPS_PROXY"]);
        let all = ["PATH", "https_proxy", "HTTPS_PROXY", "no_proxy", "NO_PROXY"];
        assert_eq!(names(false), all);
    }
}
