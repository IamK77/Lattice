//! Repositories here are made by the tests and read by `file://` or from a
//! server on this machine, which `fetch` itself refuses.
#![cfg(unix)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::process::Command;
use std::sync::{Arc, Mutex};

use super::copy::{exceeds, open, Most, MOST};
use super::*;

const LONG: Duration = Duration::from_secs(60);

fn fetch_from(
    source: &Source,
    protocol: &str,
    library: &Path,
    time: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Result<Fetched, FetchError> {
    obtain_from(source, None, &by(protocol), library, time, cancelled)?.take(
        None,
        &copy::MOST,
        cancelled,
    )
}

/// As for an address that a person gave.
fn by(protocol: &str) -> By<'_> {
    By {
        protocol,
        route: None,
    }
}

fn folder_from(source: &Path, library: &Path) -> Result<Fetched, FetchError> {
    fetch(&source.display().to_string(), library, &|| false)
}

fn clone_from(repository: &Path, library: &Path) -> Result<Fetched, FetchError> {
    let url = Url::from_file_path(repository).unwrap();
    fetch_from(&Source::Repository(url), "file", library, LONG, &|| false)
}

fn why(fetched: Result<Fetched, FetchError>) -> String {
    match fetched.expect_err("nothing should arrive") {
        FetchError::Failed(why) => why,
        FetchError::Cancelled => panic!("cancelled"),
    }
}

/// Names within a folder, sorted, with `/` after those of folders.
fn all_in(folder: &Path) -> Vec<String> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        if entry.file_type().unwrap().is_dir() {
            names.extend(
                all_in(&entry.path())
                    .iter()
                    .map(|below| format!("{name}/{below}")),
            );
            names.push(format!("{name}/"));
        } else {
            names.push(name);
        }
    }
    names.sort();
    names
}

fn is_empty(folder: &Path) -> bool {
    std::fs::read_dir(folder).unwrap().next().is_none()
}

fn git(at: &Path, arguments: &[&str]) {
    let done = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args([
            "-c",
            "protocol.file.allow=always",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(arguments)
        .current_dir(at)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(done.status.success(), "{arguments:?}: {done:?}");
}

/// Everything in `folder` as one commit.
fn commit(folder: &Path) {
    git(folder, &["init", "--quiet"]);
    git(folder, &["add", "--all"]);
    git(folder, &["commit", "--quiet", "--message=all"]);
}

#[test]
fn a_source_is_a_folder_or_an_https_address() {
    for refused in [
        "",
        " ",
        "-",
        "-x",
        "--branch=x",
        "http://example.com/skills",
        "ssh://git@example.com/skills",
        "git://example.com/skills",
        "file:///tmp/skills",
        "ext://example.com/skills",
        "fd::17://a",
        "ext::sh -c true ://",
        "https://",
        "https://somebody@example.com/skills",
        "https://somebody:secret@example.com/skills",
        "https://:secret@example.com/skills",
        "https://example.com/skills\nmore",
        "https://example.com/\u{202e}skills",
        "./skills\0",
    ] {
        assert!(Source::read(refused).is_err(), "{refused:?}");
        let library = tempfile::tempdir().unwrap();
        assert!(!why(fetch(refused, library.path(), &|| false)).contains("secret"));
        assert!(is_empty(library.path()), "{refused:?}");
    }
    let address = |source| Source::Repository(Url::parse(source).unwrap());
    for (source, read) in [
        (
            "https://example.com/a/b",
            address("https://example.com/a/b"),
        ),
        (
            "HTTPS://Example.com/a.git",
            address("https://example.com/a.git"),
        ),
        // Git is given the address as it was understood here
        (
            "https://example.com\\@elsewhere.example/a",
            address("https://example.com/@elsewhere.example/a"),
        ),
        ("./a", Source::Folder("./a".into())),
        (
            "a folder/of mine",
            Source::Folder("a folder/of mine".into()),
        ),
        ("skills.git", Source::Folder("skills.git".into())),
        (
            "\u{2764}\u{fe0f}",
            Source::Folder("\u{2764}\u{fe0f}".into()),
        ),
    ] {
        assert_eq!(Source::read(source), Ok(read));
    }
}

/// These never get to git: they are looked for as folders.
#[test]
fn what_git_would_read_as_another_transport_is_no_folder() {
    let library = tempfile::tempdir().unwrap();
    let marker = library.path().join("ran");
    for source in [
        format!("ext::sh -c touch% {}", marker.display()),
        "git@example.com:a/b.git".to_string(),
        "example.com:a/b".to_string(),
        "fd::0".to_string(),
        "https:example.com/a".to_string(),
    ] {
        let why = why(fetch(&source, library.path(), &|| false));
        assert!(why.contains("there is no folder"), "{why}");
        assert!(why.contains("https://"), "{why}");
        assert!(is_empty(library.path()));
    }
}

#[test]
fn a_folder_is_copied_without_what_is_no_part_of_it() {
    let (from, library) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let at = |name: &str| from.path().join(name);
    for folder in [".git/hooks", "scripts/.GIT", "empty"] {
        std::fs::create_dir_all(at(folder)).unwrap();
    }
    std::fs::write(at(".git/config"), "url = https://x:secret@example.com").unwrap();
    std::fs::write(at("scripts/.GIT/config"), "secret").unwrap();
    std::fs::write(at("SKILL.md"), "text").unwrap();
    std::fs::write(at(".gitignore"), "*.log").unwrap();
    std::fs::write(at("scripts/run"), "#!/bin/sh").unwrap();
    std::fs::set_permissions(at("scripts/run"), PermissionsExt::from_mode(0o4755)).unwrap();
    std::fs::write(at("notes"), "mine").unwrap();
    std::fs::set_permissions(at("notes"), PermissionsExt::from_mode(0o600)).unwrap();
    symlink("/etc/hosts", at("link")).unwrap();
    symlink("scripts", at("linked-folder")).unwrap();
    // A submodule and a worktree have a file of this name
    std::fs::write(at("empty/.git"), "gitdir: ../elsewhere").unwrap();

    let fetched = folder_from(from.path(), library.path()).unwrap();
    let expected = [
        ".gitignore",
        "SKILL.md",
        "empty/",
        "notes",
        "scripts/",
        "scripts/run",
    ];
    assert_eq!(all_in(&fetched.folder()), expected);
    let mode = |name| {
        let file = fetched.folder().join(name).metadata().unwrap();
        file.permissions().mode() & 0o7777
    };
    assert_eq!((mode("scripts/run"), mode("notes")), (0o755, 0o600));
    let left_out = fetched.left_out.as_deref().unwrap();
    assert!(left_out.contains("link") && left_out.contains("linked-folder"));
    assert!(!left_out.contains(".git"), "{left_out}");
}

/// Reading a pipe waits for somebody to write.
#[test]
fn a_pipe_is_left_out_and_not_waited_for() {
    let (from, library) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::write(from.path().join("SKILL.md"), "text").unwrap();
    let pipe = from.path().join("line\nbreak");
    let made = Command::new("mkfifo").arg(&pipe).status().unwrap();
    assert!(made.success());
    let begun = Instant::now();
    let fetched = folder_from(from.path(), library.path()).unwrap();
    assert!(begun.elapsed() < Duration::from_secs(10));
    assert_eq!(all_in(&fetched.folder()), ["SKILL.md"]);
    let left_out = fetched.left_out.as_deref().unwrap();
    assert!(left_out.ends_with("line break"), "{left_out:?}");
}

#[test]
fn a_source_that_is_too_large_is_refused_and_leaves_nothing() {
    let refused = |fill: &dyn Fn(&Path)| {
        let (from, library) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        fill(from.path());
        let why = why(folder_from(from.path(), library.path()));
        assert!(is_empty(library.path()));
        why
    };
    let large = refused(&|from| {
        let half = std::fs::File::create(from.join("half")).unwrap();
        half.set_len(MOST.bytes / 2).unwrap();
        let rest = std::fs::File::create(from.join("rest")).unwrap();
        rest.set_len(MOST.bytes / 2 + 1).unwrap();
    });
    assert!(large.contains("larger than 100 MiB"), "{large}");
    let deep = refused(&|from| std::fs::create_dir_all(from.join("a/".repeat(40))).unwrap());
    assert!(deep.contains("within each other"), "{deep}");
}

#[test]
fn a_folder_that_is_filled_is_measured_while_it_is() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::create_dir(folder.path().join("below")).unwrap();
    std::fs::write(folder.path().join("below/file"), [0; 5000]).unwrap();
    symlink("/", folder.path().join("everything")).unwrap();
    let than = |entries, bytes| Most {
        entries,
        bytes,
        file: 0,
    };
    assert!(!exceeds(folder.path(), &than(3, 10_000)));
    assert!(exceeds(folder.path(), &than(2, 10_000)));
    assert!(exceeds(folder.path(), &than(3, 4000)));
    assert!(!exceeds(&folder.path().join("not there yet"), &than(0, 0)));
}

#[test]
fn the_number_of_files_is_limited_too() {
    let base = tempfile::tempdir().unwrap();
    let from = base.path().join("from");
    std::fs::create_dir_all(from.join("a/b")).unwrap();
    std::fs::create_dir(from.join(".git")).unwrap();
    symlink("a", from.join("link")).unwrap();
    let copied = |to: &str, entries| {
        let most = Most {
            entries,
            bytes: 0,
            file: 0,
        };
        copy::folder(&from, &base.path().join(to), base.path(), &most, &|| Ok(()))
    };
    assert!(copied("enough", 4).is_ok());
    let Err(FetchError::Failed(why)) = copied("one-less", 3) else {
        panic!("copied");
    };
    assert!(why.contains("more than 3 files"), "{why}");
}

/// The library may be within the source, as with `.` for a project.
#[test]
fn a_fetch_does_not_copy_what_it_is_copying() {
    let project = tempfile::tempdir().unwrap();
    let library = project.path().join(".lattice/skills");
    std::fs::create_dir_all(&library).unwrap();
    std::fs::write(project.path().join("SKILL.md"), "text").unwrap();
    let fetched = folder_from(project.path(), &library).unwrap();
    let expected = [".lattice/", ".lattice/skills/", "SKILL.md"];
    assert_eq!(all_in(&fetched.folder()), expected);
}

#[test]
fn a_fetched_folder_takes_a_name_that_is_free_or_none() {
    let (from, library) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::write(from.path().join("file"), "new").unwrap();
    let place = |name: &str| {
        let fetched = folder_from(from.path(), library.path()).unwrap();
        fetched.place(name)
    };
    assert!(place("one").is_ok());
    assert!(matches!(place("one"), Err(NotPlaced::Exists)));
    symlink("/nowhere", library.path().join("dangling")).unwrap();
    assert!(matches!(place("dangling"), Err(NotPlaced::Exists)));
    let long = "a".repeat(200);
    for name in [
        "",
        ".",
        "..",
        "../out",
        "a/b",
        "a\\b",
        "/tmp/out",
        ".hidden",
        "-a",
        "a\nb",
        "a\u{200b}",
        &long,
    ] {
        assert!(matches!(place(name), Err(NotPlaced::Failed(_))), "{name:?}");
    }
    assert_eq!(all_in(library.path()), ["dangling", "one/", "one/file"]);
}

/// Each fetch has a folder of its own, and one of each name is put in place.
#[test]
fn fetches_at_the_same_time_do_not_meet() {
    let base = tempfile::tempdir().unwrap();
    let library = base.path().join("library");
    std::fs::create_dir(&library).unwrap();
    for n in 0..8 {
        let source = base.path().join(n.to_string());
        std::fs::create_dir(&source).unwrap();
        for file in 0..50 {
            std::fs::write(source.join(file.to_string()), n.to_string()).unwrap();
        }
    }
    let placed: usize = std::thread::scope(|scope| {
        let fetches: Vec<_> = (0..8)
            .map(|n| {
                let (source, library) = (base.path().join(n.to_string()), &library);
                scope.spawn(move || {
                    let fetched = folder_from(&source, library).unwrap();
                    match fetched.place("the-one") {
                        Ok(()) => 1,
                        Err(NotPlaced::Exists) => 0,
                        Err(NotPlaced::Failed(e)) => panic!("{e}"),
                    }
                })
            })
            .collect();
        fetches.into_iter().map(|fetch| fetch.join().unwrap()).sum()
    });
    assert_eq!(placed, 1);
    let one = library.join("the-one");
    let read = |file: usize| std::fs::read(one.join(file.to_string())).unwrap();
    assert!((0..50).all(|file| read(file) == read(0)));
    assert_eq!(std::fs::read_dir(&library).unwrap().count(), 1);
}

#[test]
fn a_repository_arrives_as_its_files() {
    let base = tempfile::tempdir().unwrap();
    let (part, whole) = (base.path().join("part"), base.path().join("whole"));
    for repository in [&part, &whole] {
        std::fs::create_dir(repository).unwrap();
        std::fs::write(repository.join("SKILL.md"), "text").unwrap();
    }
    commit(&part);
    std::fs::write(whole.join(".gitattributes"), "* filter=run text\n").unwrap();
    std::fs::create_dir(whole.join("scripts")).unwrap();
    std::fs::write(whole.join("scripts/run"), "#!/bin/sh").unwrap();
    std::fs::set_permissions(whole.join("scripts/run"), PermissionsExt::from_mode(0o755)).unwrap();
    symlink("/etc/hosts", whole.join("link")).unwrap();
    commit(&whole);
    let address = part.display().to_string();
    git(&whole, &["submodule", "--quiet", "add", &address, "part"]);
    commit(&whole);

    let library = tempfile::tempdir().unwrap();
    let fetched = clone_from(&whole, library.path()).unwrap();
    let expected = [
        ".gitattributes",
        ".gitmodules",
        "SKILL.md",
        "part/",
        "scripts/",
        "scripts/run",
    ];
    assert_eq!(all_in(&fetched.folder()), expected);
    let told = fetched.left_out.as_deref().unwrap();
    let expected = ": link; empty, because submodules are not fetched: part";
    assert!(told.ends_with(expected), "{told}");
    drop(fetched);
    assert!(is_empty(library.path()));

    let missing = why(clone_from(&base.path().join("missing"), library.path()));
    assert!(missing.contains("git clone failed"), "{missing}");
    assert!(missing.contains("without your own settings"), "{missing}");
    assert!(is_empty(library.path()));
}

/// `file` is not `https`, and the same goes for where a server redirects to.
#[test]
fn git_speaks_the_one_protocol_it_is_allowed() {
    let base = tempfile::tempdir().unwrap();
    std::fs::write(base.path().join("SKILL.md"), "text").unwrap();
    commit(base.path());
    let library = tempfile::tempdir().unwrap();
    let url = Source::Repository(Url::from_file_path(base.path()).unwrap());
    let refused = why(fetch_from(&url, "https", library.path(), LONG, &|| false));
    assert!(refused.contains("not allowed"), "{refused}");
}

/// A server that keeps the beginning of each request, and answers with this.
fn server(answer: String) -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let asked = Arc::new(Mutex::new(Vec::new()));
    let keep = Arc::clone(&asked);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0; 4096];
            let read = stream.read(&mut request).unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..read]).into_owned();
            keep.lock().unwrap().push(request);
            let _ = stream.write_all(answer.as_bytes());
        }
    });
    (port, asked)
}

fn over_http(port: u16, library: &Path, time: Duration) -> Result<Fetched, FetchError> {
    let url = Url::parse(&format!("http://127.0.0.1:{port}/skills")).unwrap();
    fetch_from(&Source::Repository(url), "http", library, time, &|| false)
}

const CHILD: &str = "LATTICE_FETCH_TEST";

/// Everything the person has set up for git.
/// Runs again as a program of its own, because the environment is of a program.
#[test]
fn git_gets_neither_settings_nor_passwords() {
    let name = "fetch::tests::git_gets_neither_settings_nor_passwords";
    if std::env::var_os(CHILD).is_none() {
        let home = tempfile::tempdir().unwrap();
        let at = |name: &str| home.path().join(name);
        // It leaves a file behind for each time that it runs
        let program = at("program");
        let ran = at("ran");
        std::fs::create_dir(&ran).unwrap();
        let script = format!("#!/bin/sh\nenv > '{}'/$$\n", ran.display());
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, PermissionsExt::from_mode(0o755)).unwrap();
        std::fs::create_dir_all(at("template/hooks")).unwrap();
        std::fs::copy(&program, at("template/hooks/post-checkout")).unwrap();
        let program = program.display();
        let settings = format!(
            "[init]\ntemplateDir = {}\n[core]\nfsmonitor = {program}\nhooksPath = {}\n\
             [credential]\nhelper = !{program}\n[filter \"run\"]\nsmudge = {program}\n\
             required = true\n",
            at("template").display(),
            at("template/hooks").display(),
        );
        std::fs::write(at(".gitconfig"), &settings).unwrap();
        std::fs::write(
            at(".netrc"),
            "machine 127.0.0.1 login somebody password from-netrc\n",
        )
        .unwrap();
        // The working directory is a repository with the same settings
        let project = at("project");
        std::fs::create_dir(&project).unwrap();
        git(&project, &["init", "--quiet"]);
        std::fs::write(project.join(".git/config"), &settings).unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture"])
            .current_dir(&project)
            .env(CHILD, "1")
            .env("HOME", home.path())
            .env("NO_PROXY", "127.0.0.1")
            .env("GIT_SSH_COMMAND", program.to_string())
            .env("GIT_ASKPASS", program.to_string())
            .env("GIT_TEMPLATE_DIR", at("template"))
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "core.hooksPath")
            .env("GIT_CONFIG_VALUE_0", at("template/hooks"))
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{said}\n{errors}");
        assert!(said.contains("1 passed; 0 failed"), "{said}");
        assert!(is_empty(&ran), "a program of the person's settings ran");
        return;
    }
    let base = tempfile::tempdir().unwrap();
    std::fs::write(base.path().join("SKILL.md"), "text").unwrap();
    std::fs::write(base.path().join(".gitattributes"), "* filter=run\n").unwrap();
    commit(base.path());
    // Within the project, whose settings a git that runs there would read
    let library = std::env::current_dir().unwrap().join("skills");
    std::fs::create_dir(&library).unwrap();
    let fetched = clone_from(base.path(), &library).unwrap();
    let text = std::fs::read_to_string(fetched.folder().join("SKILL.md"));
    assert_eq!(text.unwrap(), "text");

    let (port, asked) = server(
        "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"a\"\r\n\
         Content-Length: 0\r\nConnection: close\r\n\r\n"
            .to_string(),
    );
    let refused = why(over_http(port, &library, LONG));
    assert!(refused.contains("git clone failed"), "{refused}");
    let asked = asked.lock().unwrap();
    assert!(!asked.is_empty(), "{refused}");
    for request in asked.iter() {
        assert!(
            !request.to_lowercase().contains("authorization"),
            "{request}"
        );
    }
}

/// Git follows the first redirect of a server by itself.
#[test]
fn a_redirect_to_another_protocol_is_not_followed() {
    let other = TcpListener::bind("127.0.0.1:0").unwrap();
    other.set_nonblocking(true).unwrap();
    let place = other.local_addr().unwrap();
    let library = tempfile::tempdir().unwrap();
    for location in [format!("https://{place}/a"), "file:///a".to_string()] {
        let (port, asked) = server(format!(
            "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\n\
             Connection: close\r\n\r\n"
        ));
        let refused = why(over_http(port, library.path(), LONG));
        assert!(refused.contains("git clone failed"), "{refused}");
        assert!(!asked.lock().unwrap().is_empty());
        assert!(other.accept().is_err(), "it went to {location}");
        assert!(is_empty(library.path()));
    }
}

#[test]
fn a_server_that_never_answers_is_given_up() {
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = silent.local_addr().unwrap().port();
    let library = tempfile::tempdir().unwrap();
    let begun = Instant::now();
    let refused = why(over_http(port, library.path(), Duration::from_secs(1)));
    assert!(refused.contains("not here after 1 seconds"), "{refused}");
    let url = Url::parse(&format!("http://127.0.0.1:{port}/skills")).unwrap();
    let source = Source::Repository(url);
    let ended = fetch_from(&source, "http", library.path(), LONG, &|| {
        begun.elapsed() > Duration::from_secs(2)
    });
    assert!(matches!(ended, Err(FetchError::Cancelled)));
    assert!(begun.elapsed() < Duration::from_secs(20));
    assert!(is_empty(library.path()));
}

/// Runs the calling test again, with this script as the only git in `PATH`, in a
/// project that has another one in a folder that `PATH` names as a relative
/// place. `None` in the parent, once that has passed.
///
/// Asked for the commit, it answers. What else it is asked is up to the script.
fn with_git(name: &str, script: &str) -> Option<PathBuf> {
    let script = format!(
        "printf '%s ' \"$@\" >> \"$0.log\"; echo >> \"$0.log\"\n\
         case \" $* \" in *' rev-parse '*) echo {COMMIT}; exit;; esac\n{script}"
    );
    let script = script.as_str();
    let name = format!("fetch::tests::{name}");
    if std::env::var(CHILD).as_deref() == Ok(&name) {
        return Some(std::env::current_dir().unwrap());
    }
    let base = tempfile::tempdir().unwrap();
    for (folder, script) in [("programs", script), ("project/tools", "touch \"$0.ran\"")] {
        let git = base.path().join(folder).join("git");
        std::fs::create_dir_all(git.parent().unwrap()).unwrap();
        std::fs::write(&git, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&git, PermissionsExt::from_mode(0o755)).unwrap();
    }
    let programs = base.path().join("programs");
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name, "--nocapture"])
        .current_dir(base.path().join("project"))
        .env_clear()
        .env(
            "PATH",
            format!("tools:{}:/usr/bin:/bin", programs.display()),
        )
        .env("HOME", base.path())
        .env(CHILD, &name)
        // To be passed on, and not
        .env("https_proxy", "http://127.0.0.1:1")
        .env("ANTHROPIC_API_KEY", "a-key")
        .env("GIT_TRACE", "1")
        .env("GIT_SSL_NO_VERIFY", "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}\n{errors}");
    assert!(said.contains("1 passed; 0 failed"), "{said}");
    assert!(!base.path().join("project/tools/git.ran").exists());
    None
}

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

/// `fetch` itself, with an address nobody is asked for.
fn from_stand_in(library: &Path, cancelled: &dyn Fn() -> bool) -> Result<Fetched, FetchError> {
    let source = Source::read("https://example.com/skills").unwrap();
    fetch_from(&source, "https", library, LONG, cancelled)
}

/// All that git is started with. A line more or less here is a decision.
#[test]
fn git_gets_what_is_listed_here_and_nothing_else() {
    let Some(project) = with_git(
        "git_gets_what_is_listed_here_and_nothing_else",
        r#"for last; do :; done
mkdir "$last"
exec > "$last/seen"
env | grep -v '^PWD=\|^OLDPWD=\|^SHLVL=\|^_=' | sort
pwd
test "$(ps -o pgid= -p $$ | tr -d ' ')" = $$ && echo in a group of its own
test "$(ulimit -f)" = unlimited || echo with a limit for files
printf '%s\n' "$@"
# More than a pipe holds
head -c 300000 /dev/zero | tr '\0' x >&2"#,
    ) else {
        return;
    };
    let library = tempfile::tempdir().unwrap();
    let fetched = from_stand_in(library.path(), &|| false).unwrap();
    let seen = std::fs::read_to_string(fetched.folder().join("seen")).unwrap();
    let room = fetched.room.path().display().to_string();
    let path = std::env::var("PATH").unwrap();
    let seen = seen.replace(&room, "ROOM").replace(&path, "PATHS");
    let expected = "\
GIT_ALLOW_PROTOCOL=https
GIT_ATTR_NOSYSTEM=1
GIT_CONFIG_GLOBAL=/dev/null
GIT_CONFIG_NOSYSTEM=1
GIT_TERMINAL_PROMPT=0
HOME=ROOM/home
LC_ALL=C
PATH=PATHS
https_proxy=http://127.0.0.1:1
/
in a group of its own
with a limit for files
-c
core.hooksPath=/dev/null
-c
core.fsmonitor=false
-c
credential.helper=
-c
gc.auto=0
-c
maintenance.auto=false
-c
http.lowSpeedLimit=1
-c
http.lowSpeedTime=60
clone
--quiet
--depth=1
--single-branch
--no-tags
--no-recurse-submodules
--template=
--
https://example.com/skills
ROOM/clone
";
    assert_eq!(seen, expected, "{}", project.display());
}

/// What it is asked, without the settings that are the same each time.
#[test]
fn a_reference_is_a_name_or_a_commit_and_nothing_else() {
    let Some(_) = with_git(
        "a_reference_is_a_name_or_a_commit_and_nothing_else",
        r#"for last; do :; done
case " $* " in *' clone '*|*' init '*) mkdir "$last";; esac"#,
    ) else {
        return;
    };
    let library = tempfile::tempdir().unwrap();
    let source = Source::read("https://example.com/skills").unwrap();
    let obtain = |reference: &str| {
        let path = library.path();
        obtain_from(&source, Some(reference), &by("https"), path, LONG, &|| {
            false
        })
    };
    let path = std::env::var("PATH").unwrap();
    let programs = path.split(':').find(|entry| entry.ends_with("/programs"));
    let log = Path::new(programs.unwrap()).join("git.log");
    let asked = |reference: &str| {
        let _ = std::fs::remove_file(&log);
        let obtained = obtain(reference).expect("obtained");
        assert_eq!(obtained.commit.as_deref(), Some(COMMIT));
        let room = obtained.room.path().display().to_string();
        let said = std::fs::read_to_string(&log)
            .unwrap()
            .replace(&room, "ROOM");
        let after = |line: &str| {
            let settings = line.split_once("http.lowSpeedTime=60 ").unwrap();
            settings.1.trim().to_string()
        };
        said.lines().map(after).collect::<Vec<_>>()
    };
    let verify = "-C ROOM/clone rev-parse --verify HEAD";
    assert_eq!(
        asked("v1.2/rc-3"),
        [
            "clone --quiet --depth=1 --single-branch --no-tags --no-recurse-submodules \
             --template= --branch=v1.2/rc-3 -- https://example.com/skills ROOM/clone",
            verify,
        ]
    );
    assert_eq!(
        asked(COMMIT),
        [
            "init --quiet --template= -- ROOM/clone".to_string(),
            format!(
                "-C ROOM/clone fetch --quiet --depth=1 --no-tags --no-recurse-submodules \
                 -- https://example.com/skills {COMMIT}"
            ),
            "-C ROOM/clone checkout --quiet --detach FETCH_HEAD".to_string(),
            verify.to_string(),
        ]
    );
    let _ = std::fs::remove_file(&log);
    for refused in [
        "", "-x", "+main", "a..b", "a@{1}", "a b", "a:b", "a\nb", "a^", "~1", "/a", "*",
    ] {
        assert!(obtain(refused).is_err(), "{refused:?}");
    }
    assert!(!log.exists(), "git was asked");
}

#[test]
fn a_repository_gives_the_state_that_is_asked_for() {
    let base = tempfile::tempdir().unwrap();
    let repository = base.path().join("repository");
    std::fs::create_dir(&repository).unwrap();
    let state = |text: &str| {
        std::fs::write(repository.join("SKILL.md"), text).unwrap();
        commit(&repository);
        let head = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&repository)
            .output()
            .unwrap();
        String::from_utf8(head.stdout).unwrap().trim().to_string()
    };
    let first = state("first");
    git(&repository, &["tag", "v1"]);
    let second = state("second");
    git(&repository, &["branch", "other"]);
    let third = state("third");
    // As the services for repositories do
    git(
        &repository,
        &["config", "uploadpack.allowAnySHA1InWant", "true"],
    );
    let url = Source::Repository(Url::from_file_path(&repository).unwrap());
    let library = tempfile::tempdir().unwrap();
    for (reference, commit, text) in [
        (None, &third, "third"),
        (Some("v1"), &first, "first"),
        (Some("other"), &second, "second"),
        (Some(second.as_str()), &second, "second"),
    ] {
        let path = library.path();
        let obtained = obtain_from(&url, reference, &by("file"), path, LONG, &|| false);
        let obtained = obtained.expect("obtained");
        assert_eq!(obtained.commit.as_ref(), Some(commit), "{reference:?}");
        let fetched = obtained.take(None, &copy::MOST, &|| false).unwrap();
        let read = std::fs::read_to_string(fetched.folder().join("SKILL.md"));
        assert_eq!(read.unwrap(), text);
        assert_eq!(all_in(&fetched.folder()), ["SKILL.md"]);
    }
    let missing = obtain_from(
        &url,
        Some("none"),
        &by("file"),
        library.path(),
        LONG,
        &|| false,
    );
    assert!(missing.is_err());
    assert!(is_empty(library.path()));
}

#[test]
fn one_folder_of_a_source_is_chosen_without_leaving_it() {
    let (from, library) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let outside = tempfile::tempdir().unwrap();
    for folder in ["a/b", "c", ".git/d", "e"] {
        std::fs::create_dir_all(from.path().join(folder)).unwrap();
        std::fs::write(from.path().join(folder).join("SKILL.md"), folder).unwrap();
    }
    std::fs::write(outside.path().join("SKILL.md"), "outside").unwrap();
    symlink(outside.path(), from.path().join("link")).unwrap();
    symlink("SKILL.md", from.path().join("a/SKILL.md")).unwrap();
    let source = from.path().display().to_string();
    let obtain = || {
        let obtained = obtain(&source, None, Reach::Anywhere, library.path(), &|| false);
        obtained.expect("obtained")
    };
    let named = |most| obtain().folders_with("SKILL.md", most, &|| false).unwrap();
    let all = named(100);
    assert_eq!(all, [Path::new("c"), Path::new("e"), Path::new("a/b")]);
    assert_eq!(named(2).len(), 2);
    let stopped = obtain().folders_with("SKILL.md", 2, &|| true);
    assert!(matches!(stopped, Err(FetchError::Cancelled)));
    let take = |path: &str| obtain().take(Some(Path::new(path)), &copy::MOST, &|| false);
    for path in ["a/b", "./a/b/"] {
        let fetched = take(path).unwrap();
        assert_eq!(all_in(&fetched.folder()), ["SKILL.md"]);
        let read = std::fs::read_to_string(fetched.folder().join("SKILL.md"));
        assert_eq!(read.unwrap(), "a/b");
    }
    let absolute = outside.path().display().to_string();
    for path in [
        "..",
        "a/../..",
        "link",
        "none",
        ".git/d",
        ".GIT/d",
        "c/SKILL.md",
        &absolute,
    ] {
        why(take(path));
    }
    assert!(is_empty(library.path()));
}

#[test]
fn stopping_git_stops_what_it_started() {
    let Some(project) = with_git(
        "stopping_git_stops_what_it_started",
        r#"sleep 300 & echo $! > "$HOME/../../../helper"
wait"#,
    ) else {
        return;
    };
    // The home of git is below the library, which is in the project here
    let library = project.join("skills");
    std::fs::create_dir(&library).unwrap();
    let helper = || std::fs::read_to_string(project.join("helper")).unwrap_or_default();
    let ended = from_stand_in(&library, &|| helper().ends_with('\n'));
    assert!(matches!(ended, Err(FetchError::Cancelled)), "{ended:?}");
    let helper = helper();
    let begun = Instant::now();
    let alive = || {
        let looked = Command::new("/bin/kill")
            .args(["-0", helper.trim()])
            .output();
        looked.unwrap().status.success()
    };
    while alive() {
        assert!(
            begun.elapsed() < Duration::from_secs(10),
            "{helper} goes on"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Many files that are each allowed.
#[test]
fn a_repository_that_unpacks_to_too_much_is_stopped() {
    let Some(_) = with_git(
        "a_repository_that_unpacks_to_too_much_is_stopped",
        r#"for last; do :; done
mkdir "$last"
for n in 1 2 3 4; do
    dd if=/dev/zero of="$last/$n" bs=1 count=1 seek=100000000 || exit 1
done
sleep 300"#,
    ) else {
        return;
    };
    let library = tempfile::tempdir().unwrap();
    let refused = why(from_stand_in(library.path(), &|| false));
    assert!(refused.contains("the repository is too large"), "{refused}");
    assert!(is_empty(library.path()));
}

/// It cannot be written, and that is no matter of settings or passwords.
#[test]
fn a_file_that_is_too_large_is_named_as_the_reason() {
    let Some(_) = with_git(
        "a_file_that_is_too_large_is_named_as_the_reason",
        r#"for last; do :; done
mkdir "$last"
dd if=/dev/zero of="$last/large" bs=1 count=1 seek=104857600"#,
    ) else {
        return;
    };
    let library = tempfile::tempdir().unwrap();
    let refused = why(from_stand_in(library.path(), &|| false));
    assert!(refused.contains("a file larger than 100 MiB"), "{refused}");
    assert!(!refused.contains("passwords"), "{refused}");
    assert!(is_empty(library.path()));
}

/// Between finding a file and opening it, somebody can put something else there.
#[test]
fn only_a_regular_file_is_opened() {
    let folder = tempfile::tempdir().unwrap();
    let at = |name: &str| folder.path().join(name);
    std::fs::write(at("file"), "text").unwrap();
    symlink("file", at("link")).unwrap();
    let made = Command::new("mkfifo").arg(at("pipe")).status().unwrap();
    assert!(made.success());
    assert!(open(&at("file"), true).unwrap().is_some());
    assert!(open(&at("file"), false).unwrap().is_none());
    assert!(open(&at("link"), true).is_err());
    assert!(open(&at("pipe"), true).unwrap().is_none());
    assert!(open(folder.path(), true).unwrap().is_none());
}

#[test]
fn what_is_only_pointed_to_is_told() {
    let (from, library) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let pointer = "version https://git-lfs.github.com/spec/v1\noid sha256:0\nsize 5\n";
    std::fs::write(from.path().join("data.bin"), pointer).unwrap();
    std::fs::write(from.path().join("short"), "version").unwrap();
    // Two submodules, of which one was fetched, and a folder that is just empty
    for folder in ["parts/one", "parts/two", "empty"] {
        std::fs::create_dir_all(from.path().join(folder)).unwrap();
    }
    std::fs::write(from.path().join("parts/one/.git"), "gitdir: x").unwrap();
    std::fs::write(from.path().join("parts/two/file"), "").unwrap();
    let modules = "[submodule \"a\"]\n\tpath = parts/one\n[submodule \"b\"]\n\tpath=parts/two\n";
    std::fs::write(from.path().join(".gitmodules"), modules).unwrap();
    let fetched = folder_from(from.path(), library.path()).unwrap();
    let read = |name: &str| std::fs::read_to_string(fetched.folder().join(name)).unwrap();
    assert_eq!(
        (read("data.bin"), read("short")),
        (pointer.into(), "version".into())
    );
    let told = fetched.left_out.as_deref().unwrap();
    let expected = "in Git LFS: data.bin; empty, because submodules are not fetched: parts/one";
    assert!(told.ends_with(expected), "{told}");
    assert!(!told.contains("short") && !told.contains("links"), "{told}");
}

#[test]
fn a_repository_without_a_working_folder_is_named_as_one() {
    let base = tempfile::tempdir().unwrap();
    git(base.path(), &["init", "--quiet", "--bare", "bare.git"]);
    let library = tempfile::tempdir().unwrap();
    let refused = why(folder_from(&base.path().join("bare.git"), library.path()));
    assert!(refused.contains("without a working folder"), "{refused}");
    assert!(is_empty(library.path()));
}

#[test]
fn what_a_killed_fetch_left_goes_after_an_hour() {
    let (from, library) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let at = |name: &str| library.path().join(name);
    let hours_ago = |hours: u64| std::time::SystemTime::now() - Duration::from_secs(hours * 3600);
    let old = [
        ".staging",
        ".staging-aB3dE6",
        "a-skill",
        ".other",
        ".stagingarea",
        ".staging-notes",
    ];
    for name in old.iter().chain(&[".staging-new123"]) {
        std::fs::create_dir(at(name)).unwrap();
        std::fs::write(at(name).join("SKILL.md"), "text").unwrap();
    }
    symlink(from.path(), at(".staging-link12")).unwrap();
    for name in old {
        let folder = std::fs::File::open(at(name)).unwrap();
        folder.set_modified(hours_ago(2)).unwrap();
    }
    drop(folder_from(from.path(), library.path()).unwrap());
    let left: Vec<_> = all_in(library.path());
    let folders: Vec<_> = left.iter().filter(|name| !name.ends_with(".md")).collect();
    let expected = [
        ".other/",
        ".staging-link12",
        ".staging-new123/",
        ".staging-notes/",
        ".stagingarea/",
        "a-skill/",
    ];
    assert_eq!(folders, expected);
}

/// A person can take hours to read what is in a skill.
#[test]
fn a_folder_goes_when_nobody_uses_it_and_not_before() {
    let (from, library) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    std::fs::write(from.path().join("SKILL.md"), "text").unwrap();
    let ago = |folder: &Path, time: Duration| {
        let folder = std::fs::File::open(folder).unwrap();
        folder
            .set_modified(std::time::SystemTime::now() - time)
            .unwrap();
    };
    let open = folder_from(from.path(), library.path()).unwrap();
    ago(&open.room(), Duration::from_secs(5 * 3600));
    drop(folder_from(from.path(), library.path()).unwrap());
    assert!(open.folder().join("SKILL.md").is_file(), "it is in use");

    // Killed: the folder is there, and nobody has the lock
    let killed = library.path().join(".staging-aB3dE6");
    std::fs::create_dir(&killed).unwrap();
    std::fs::write(killed.join(IN_USE), "").unwrap();
    drop(folder_from(from.path(), library.path()).unwrap());
    assert!(killed.is_dir(), "it may only just have been made");
    ago(&killed, Duration::from_secs(5 * 60));
    drop(folder_from(from.path(), library.path()).unwrap());
    assert!(!killed.exists());
    assert!(open.folder().is_dir());
    drop(open);
    assert!(is_empty(library.path()));
}

#[test]
fn an_address_that_the_model_chose_has_to_be_public() {
    let library = tempfile::tempdir().unwrap();
    for host in [
        "localhost",
        "127.0.0.1:8443",
        "2130706433",
        "192.168.1.1",
        "169.254.169.254",
        "[::1]",
        "[fd00::1]",
        "git.internal",
        "nas.local",
    ] {
        let source = format!("https://{host}/skills");
        let refused = obtain(&source, None, Reach::Public, library.path(), &|| false);
        let Err(FetchError::Failed(why)) = refused else {
            panic!("{host}");
        };
        assert!(why.contains("private network"), "{host}: {why}");
        assert!(why.contains("lattice skill add"), "{host}: {why}");
    }
    assert!(is_empty(library.path()));
    // A folder is no address
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("SKILL.md"), "text").unwrap();
    let source = folder.path().display().to_string();
    obtain(&source, None, Reach::Public, library.path(), &|| false).unwrap();
}

/// Nobody can look this name up, so git got there by what it was told.
#[test]
fn git_connects_where_it_is_told_and_is_not_sent_on() {
    let library = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let not_there = format!("http://skills.invalid:{port}/elsewhere");
    let (port, asked) = server(format!(
        "HTTP/1.1 302 Found\r\nLocation: {not_there}\r\nContent-Length: 0\r\n\
         Connection: close\r\n\r\n"
    ));
    let url = Url::parse(&format!("http://skills.invalid:{port}/skills")).unwrap();
    let by = By {
        protocol: "http",
        route: Some(public::Route::Direct(format!(
            "skills.invalid:{port}:127.0.0.1"
        ))),
    };
    let source = Source::Repository(url);
    let went = obtain_from(&source, None, &by, library.path(), LONG, &|| false);
    let Err(FetchError::Failed(why)) = went else {
        panic!("nothing is there");
    };
    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 1, "{why}");
    let host = format!("host: skills.invalid:{port}");
    assert!(asked[0].to_lowercase().contains(&host), "{}", asked[0]);
    assert!(why.contains("302"), "it says what the server did: {why}");
}

/// A name in another alphabet looks like one that somebody knows.
#[test]
fn an_address_is_shown_as_git_gets_it() {
    let same = "https://github.com/acme/skills";
    assert_eq!(super::address(same).as_deref(), Some(same));
    let other = super::address("https://g\u{456}thub.com/acme/skills").unwrap();
    assert!(other.starts_with("https://xn--"), "{other}");
    assert_eq!(super::address("./skills"), None);
}

#[test]
fn a_git_that_does_not_say_its_version_is_not_waited_for() {
    if with_git(
        "a_git_that_does_not_say_its_version_is_not_waited_for",
        "sleep 60",
    )
    .is_none()
    {
        return;
    }
    let begun = Instant::now();
    let stopped = git::version(&|| go_on(begun, LONG, &|| begun.elapsed().as_millis() > 500));
    assert!(matches!(stopped, Err(FetchError::Cancelled)));
    assert!(begun.elapsed() < Duration::from_secs(20));
}
