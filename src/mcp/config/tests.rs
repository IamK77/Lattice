use super::*;
use crate::own_home::ran_in_own_home;

struct Home {
    directory: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        Self { directory }
    }

    fn files(&self) -> Files {
        Files(self.directory.path().into())
    }

    fn write(&self, servers: Value) {
        let text = json!({"mcpServers": servers}).to_string();
        std::fs::write(self.files().servers(), text).unwrap();
    }

    /// Why each server is off, or `ready`
    fn states(&self) -> BTreeMap<String, String> {
        let entries = load(&self.files()).unwrap();
        let said = |state| match state {
            State::Ready { .. } => "ready".to_owned(),
            State::Off(reason) => reason,
            State::Disabled => "disabled".to_owned(),
        };
        let entries = entries.into_iter();
        entries
            .map(|entry| (entry.name, said(entry.state)))
            .collect()
    }
}

fn tool(server: &str, name: &str) -> ConfirmedTool {
    let offered_as = format!("mcp__{server}__{name}");
    ConfirmedTool {
        name: name.into(),
        declaration: json!({"name": offered_as}),
        offered_as,
        said_to_be_read_only: false,
        fingerprint: "sha256:0".into(),
    }
}

fn confirmed(server: &str, names: &[&str]) -> Confirmed {
    Confirmed {
        era: Era::Greeting,
        tools: names.iter().map(|name| tool(server, name)).collect(),
    }
}

#[test]
fn without_a_file_there_are_no_servers_and_nothing_is_written() {
    let home = Home::new();
    assert_eq!(load(&home.files()), Ok(vec![]));
    assert!(!remove(&home.files(), "a").unwrap());
    assert!(!home.files().servers().exists() && !home.files().record().exists());
}

#[test]
fn a_mistake_turns_off_one_server_and_says_what_is_wrong() {
    let home = Home::new();
    let good = json!({"command": "good"});
    add(&home.files(), "good", &good, &confirmed("good", &["x"])).unwrap();
    add(&home.files(), "off", &good, &confirmed("off", &["x"])).unwrap();
    let long = "a".repeat(25);
    home.write(json!({
        "good": good,
        "off": {"command": "good", "disabled": true},
        "new": {"command": "x"},
        "unknown": {"command": "x", "comand": "y"},
        "type": {"command": "x", "args": "-y"},
        "default": {"command": "x", "env": {"A": "${B:-c}"}},
        "missing": {"command": "x", "args": ["${LATTICE_TEST_NOT_SET}"]},
        "key": {"command": "x", "args": ["${ANTHROPIC_API_KEY}"]},
        "http": {"type": "http", "url": "https://example.com"},
        "url": {"url": "https://example.com"},
        "sse": {"type": "sse", "url": "https://example.com"},
        "both": {"url": "https://example.com", "type": "http", "command": "x"},
        "open": {"url": "http://example.com"},
        "same": {"command": "x"},
        "SAME": {"command": "x"},
        "a__b": {"command": "x"},
        (long.clone()): {"command": "x"},
        "none": null,
    }));
    let states = home.states();
    assert_eq!(states["good"], "ready");
    for (name, says) in [
        ("off", "disabled"),
        ("new", "lattice mcp check new"),
        ("unknown", "`comand`"),
        ("type", "`args`"),
        ("default", "`${B:-c}`"),
        ("missing", "LATTICE_TEST_NOT_SET is not set"),
        ("key", "a key that Lattice itself uses"),
        ("http", "lattice mcp check http"),
        ("url", "lattice mcp check url"),
        ("both", "`command`"),
        ("open", "https://"),
        ("sse", "deprecated"),
        ("same", "letter case"),
        ("SAME", "letter case"),
        ("a__b", "`__`"),
        (&long, "24 characters"),
        ("none", "invalid type"),
    ] {
        assert!(states[name].contains(says), "{name}: {}", states[name]);
    }
    assert_eq!(states.len(), 18);
}

#[test]
fn every_part_of_a_launch_has_to_be_confirmed_and_nothing_else() {
    let home = Home::new();
    let entry = json!({"command": "x", "args": ["a", "b"], "env": {"A": "1"}, "cwd": "/"});
    add(&home.files(), "s", &entry, &confirmed("s", &["x"])).unwrap();
    let with = |field: &str, value: Value| {
        let mut entry = entry.clone();
        entry[field] = value;
        home.write(json!({"s": entry}));
        home.states()["s"].clone()
    };
    for (field, value) in [
        ("command", json!("y")),
        ("args", json!(["a b"])),
        ("args", json!(["b", "a"])),
        ("args", json!(["a", "b", ""])),
        ("env", json!({"A": "2"})),
        ("env", json!({"B": "1"})),
        ("env", json!({"A": "1", "PATH": "/tmp"})),
        ("env", json!({})),
        ("cwd", json!("/tmp")),
        ("cwd", json!(null)),
    ] {
        let state = with(field, value);
        assert!(state.contains("in another way"), "{field}: {state}");
    }
    for (field, value) in [
        ("allow", json!(["*"])),
        ("timeoutSeconds", json!(1)),
        ("type", json!("stdio")),
    ] {
        assert_eq!(with(field, value), "ready", "{field}");
    }
}

/// Somebody who can write the record can also start programs. This is for
/// accidents, and so that a call never goes to another server than it says.
#[test]
fn a_record_with_the_tools_of_another_server_is_not_used() {
    let home = Home::new();
    let entry = json!({"command": "x"});
    let mut wrong_declaration = confirmed("s", &["x"]);
    wrong_declaration.tools[0].declaration["name"] = json!("Read");
    for (record, state) in [
        (confirmed("s", &["x", "y"]), "ready"),
        (confirmed("s", &[]), "ready"),
        (confirmed("other", &["x"]), "not in order"),
        (confirmed("s", &["x", "X"]), "not in order"),
        (wrong_declaration, "not in order"),
    ] {
        let _ = remove(&home.files(), "s");
        add(&home.files(), "s", &entry, &record).unwrap();
        assert!(home.states()["s"].contains(state), "{record:?}");
    }
}

#[test]
fn a_file_that_cannot_be_read_is_an_error_and_stays_as_it_is() {
    let home = Home::new();
    let files = home.files();
    let entry = json!({"command": "x"});
    let reach = Server::read(&entry).unwrap().reach;
    add(&files, "a", &entry, &confirmed("a", &["x"])).unwrap();
    for path in [files.servers(), files.record()] {
        let good = std::fs::read(&path).unwrap();
        for bad in [
            "",
            "{",
            "[]",
            "null",
            "{\"v\": 99}",
            "{\"mcpServers\": 5, \"v\": 1, \"servers\": 5}",
        ] {
            std::fs::write(&path, bad).unwrap();
            let name = path.file_name().unwrap().to_str().unwrap();
            let error = load(&files).unwrap_err();
            assert!(error.contains(name), "{bad}: {error}");
            assert!(
                add(&files, "b", &entry, &confirmed("b", &[])).is_err(),
                "{bad}"
            );
            assert!(
                confirm(&files, "a", &reach, &confirmed("a", &[])).is_err(),
                "{bad}"
            );
            assert!(remove(&files, "a").is_err(), "{bad}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), bad);
        }
        std::fs::write(&path, good).unwrap();
        assert_eq!(home.states()["a"], "ready");
    }

    // Written through, it would take the place of the link
    let home = Home::new();
    std::fs::create_dir_all(home.files().0).unwrap();
    std::os::unix::fs::symlink("nowhere", home.files().servers()).unwrap();
    let good = json!({"command": "x"});
    let problem = add(&home.files(), "a", &good, &confirmed("a", &["x"])).unwrap_err();
    assert!(problem.contains("not there"), "{problem}");
    assert!(home.files().servers().is_symlink());
}

#[test]
fn changing_one_server_leaves_the_others_and_keeps_the_files_private() {
    let home = Home::new();
    let files = home.files();
    // Kept with the person's dotfiles, with something Lattice does not know
    let elsewhere = tempfile::tempdir().unwrap();
    let kept = elsewhere.path().join("servers.json");
    let mine = json!({"type": "http", "url": "https://example.com", "x": 1});
    let document = json!({"$schema": "s", "mcpServers": {"mine": mine}});
    std::fs::write(&kept, document.to_string()).unwrap();
    std::os::unix::fs::symlink(&kept, files.servers()).unwrap();

    let entry = json!({"command": "x"});
    add(&files, "a", &entry, &confirmed("a", &["x"])).unwrap();
    add(&files, "b", &entry, &confirmed("b", &["x"])).unwrap();
    for taken in ["a", "A", "mine"] {
        let error = add(&files, taken, &entry, &confirmed("a", &[])).unwrap_err();
        assert!(error.contains("already"), "{error}");
    }
    assert!(remove(&files, "a").unwrap());
    assert!(!remove(&files, "a").unwrap());

    assert!(files.servers().is_symlink());
    let now: Value = serde_json::from_slice(&std::fs::read(&kept).unwrap()).unwrap();
    assert_eq!(
        now,
        json!({"$schema": "s", "mcpServers": {"mine": mine, "b": entry}})
    );
    assert_eq!(home.states()["b"], "ready");
    for path in [kept, files.record()] {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{}", path.display());
    }
    let left: Vec<_> = std::fs::read_dir(home.directory.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.starts_with("mcp."))
        .collect();
    assert_eq!(left, Vec::<String>::new());
}

#[test]
fn several_at_once_do_not_lose_each_other_s_servers() {
    let home = Home::new();
    let names: Vec<String> = (0..12).map(|number| format!("s{number}")).collect();
    std::thread::scope(|scope| {
        for name in &names {
            let files = home.files();
            scope.spawn(move || {
                add(
                    &files,
                    name,
                    &json!({"command": "x"}),
                    &confirmed(name, &["x"]),
                )
                .unwrap()
            });
        }
    });
    let states = home.states();
    assert_eq!(states.len(), names.len());
    assert!(states.values().all(|state| state == "ready"));
}

#[test]
fn a_launch_is_filled_with_variables_and_nothing_else_is_passed_on() {
    if ran_in_own_home() {
        return;
    }
    std::env::set_var("MINE", "s3cret value");
    std::env::set_var("SHORT", "x");
    std::env::set_var("UNRELATED", "not for servers");
    std::env::set_var("LATTICE_SEARCH_KEY_ENV", "SEARCH_WITH");
    std::env::set_var("SEARCH_WITH", "key");
    std::env::set_var("EMPTY", "");
    std::env::set_var("TERM", "dumb");
    crate::models::note_key_env("NOTED_KEY");
    std::env::set_var("NOTED_KEY", "key");

    let home = Home::new();
    let launch = Launch {
        command: "${SHORT}bin".into(),
        args: vec![
            "--token=${MINE}".into(),
            "$MINE ${SHORT}${SHORT} ${HOME}".into(),
        ],
        env: BTreeMap::from([
            ("TOKEN".into(), "${MINE}".into()),
            ("TERM".into(), "other".into()),
        ]),
        cwd: None,
    };
    let fill = |launch: &Launch| Reach::from(launch.clone()).fill(&home.files(), "s");
    let (endpoint, secrets) = fill(&launch).unwrap();
    let Endpoint::Process {
        command,
        environment,
    } = endpoint
    else {
        panic!("a program");
    };
    let person = std::env::var("HOME").unwrap();
    assert_eq!(command.get_program(), "xbin");
    let args: Vec<_> = command.get_args().collect();
    assert_eq!(args[0], "--token=s3cret value");
    assert_eq!(args[1].to_str().unwrap(), format!("$MINE xx {person}"));
    let own = home.directory.path().join("mcp/s");
    assert_eq!(command.get_current_dir(), Some(own.as_path()));
    assert!(own.is_dir());
    // What every server gets is no secret, and a path in it is worth reading
    let told = format!("s3cret value in {person}");
    assert_eq!(secrets.cover(&told), format!("[redacted] in {person}"));

    let environment: BTreeMap<_, _> = environment.into_iter().collect();
    let names: Vec<_> = environment.keys().map(String::as_str).collect();
    assert_eq!(names, ["HOME", "PATH", "TERM", "TOKEN"]);
    assert_eq!(environment["TOKEN"], "s3cret value");
    assert_eq!(environment["TERM"], "other");

    for (text, says) in [
        ("${NOT_THERE}", "NOT_THERE is not set"),
        ("${EMPTY}", "EMPTY is not set"),
        ("${SEARCH_WITH}", "a key that Lattice itself uses"),
        ("${NOTED_KEY}", "a key that Lattice itself uses"),
        ("${DEEPSEEK_API_KEY}", "a key that Lattice itself uses"),
    ] {
        for launch in [
            Launch {
                command: text.into(),
                ..launch.clone()
            },
            Launch {
                args: vec![text.into()],
                ..launch.clone()
            },
            Launch {
                env: BTreeMap::from([("A".into(), text.into())]),
                ..launch.clone()
            },
            Launch {
                cwd: Some(text.into()),
                ..launch.clone()
            },
        ] {
            let error = fill(&launch).err().unwrap();
            assert!(error.contains(says), "{text}: {error}");
            assert!(
                !error.contains("key\"") && !error.contains("s3cret"),
                "{error}"
            );
        }
    }
}

#[test]
fn an_address_is_one_that_nobody_can_listen_to_and_the_headers_are_filled() {
    if ran_in_own_home() {
        return;
    }
    std::env::set_var("MINE", "s3cret value");
    std::env::set_var("LINES", "a\r\nHost: elsewhere");
    let read = |url: &str, headers: Value| Server::read(&json!({"url": url, "headers": headers}));
    let home = Home::new();

    let headers = json!({"Authorization": "Bearer ${MINE}", "X-Team": "7"});
    let server = read("https://example.com/mcp?team=1", headers).unwrap();
    let (endpoint, secrets) = server.reach.fill(&home.files(), "s").unwrap();
    let Endpoint::Remote(address) = endpoint else {
        panic!("an address");
    };
    assert_eq!(address.url.as_str(), "https://example.com/mcp?team=1");
    assert_eq!(address.headers["authorization"], "Bearer s3cret value");
    assert_eq!(address.headers.len(), 2);
    assert!(address.token);
    assert_eq!(secrets.cover("s3cret value"), "[redacted]");
    assert!(!home.files().directory("s").exists(), "nothing runs here");

    for url in [
        "http://localhost:3000/mcp",
        "http://127.0.0.1/",
        "http://127.1.2.3:80/",
        "http://[::1]:3000/",
        "HTTPS://EXAMPLE.com",
    ] {
        assert!(read(url, json!({})).is_ok(), "{url}");
    }
    for url in [
        "http://example.com/mcp",
        "http://localhost.example.com/",
        "http://127.0.0.1.example.com/",
        "http://10.0.0.1/",
        "http://0.0.0.0/",
        "http://[::ffff:10.0.0.1]/",
        "ws://localhost/",
        "file:///etc/passwd",
        "example.com/mcp",
        "",
        "https://me:pw@example.com/",
        "https://me@example.com/",
        "https://example.com/#x",
        "https://${MINE}/",
        "https://example.com/?key=${MINE}",
    ] {
        assert!(read(url, json!({})).unwrap_err().contains("`url`"), "{url}");
    }
    for headers in [
        json!({"Host": "x"}),
        json!({"content-Length": "5"}),
        json!({"Mcp-Session-Id": "x"}),
        json!({"mcp-method": "x"}),
        json!({"a b": "x"}),
        json!({"": "x"}),
        json!({"A": "x", "a": "y"}),
        json!({"A": "x\r\nHost: y"}),
        json!({"A": "${B:-c}"}),
        json!({"A": 5}),
        json!("A: b"),
    ] {
        let error = read("https://example.com/", headers.clone()).unwrap_err();
        assert!(error.contains("`headers`"), "{headers}: {error}");
    }
    // With the scheme in the variable, and what is no token
    std::env::set_var("ALL", "Bearer correct-horse\n");
    for (headers, token) in [
        (json!({"Authorization": "${ALL}"}), true),
        (json!({"X-Pat": "${ALL}"}), true),
        (json!({"X-Api-Key": "7"}), true),
        (json!({"X-Team": "7 of nine-hundred"}), false),
        (json!({}), false),
    ] {
        let server = read("https://example.com/", headers.clone()).unwrap();
        let (endpoint, secrets) = server.reach.fill(&home.files(), "s").unwrap();
        let Endpoint::Remote(address) = endpoint else {
            panic!("an address");
        };
        assert_eq!(address.token, token, "{headers}");
        let told = secrets.cover("It is correct-horse, nine-hundred");
        let expected = match headers.to_string().contains("ALL") {
            true => "It is [redacted], nine-hundred",
            false => "It is correct-horse, nine-hundred",
        };
        assert_eq!(told, expected, "{headers}");
    }
    let error = read("https://example.com!/", json!({})).unwrap_err();
    assert!(error.contains("is not how the name of a host"), "{error}");
    let server = read("https://example.com/", json!({"A": "${LINES}"})).unwrap();
    let error = server.reach.fill(&home.files(), "s").err().unwrap();
    assert!(
        error.contains("header A") && !error.contains("elsewhere"),
        "{error}"
    );
}

#[test]
fn a_path_starts_where_the_server_works() {
    let home = Home::new();
    let fill = |command: &str, cwd: Option<&str>| {
        let launch = Launch {
            command: command.into(),
            cwd: cwd.map(str::to_owned),
            ..Launch::default()
        };
        let (endpoint, _) = Reach::from(launch).fill(&home.files(), "s").unwrap();
        let Endpoint::Process { command, .. } = endpoint else {
            panic!("a program");
        };
        let directory = command.get_current_dir().unwrap().to_owned();
        (PathBuf::from(command.get_program()), directory)
    };
    let own = home.directory.path().join("mcp/s");
    let here = std::env::current_dir().unwrap();
    assert_eq!(fill("npx", None), ("npx".into(), own.clone()));
    assert_eq!(fill("bin/x", None), (own.join("bin/x"), own.clone()));
    assert_eq!(fill("/bin/x", None), ("/bin/x".into(), own));
    let (program, directory) = fill("bin/x", Some("."));
    assert_eq!(
        directory.canonicalize().unwrap(),
        here.canonicalize().unwrap()
    );
    assert!(program.is_absolute() && program.ends_with("bin/x"));
}

#[test]
fn allow_means_whole_names_or_beginnings() {
    let server = |allow: &[&str]| Server::read(&json!({"command": "x", "allow": allow})).unwrap();
    let exact = server(&["get", "list.all"]);
    assert!(exact.allows("get") && exact.allows("list.all"));
    for other in ["Get", "gets", "ge", "", "list_all", "mcp__s__get"] {
        assert!(!exact.allows(other), "{other}");
    }
    let beginning = server(&["get_*"]);
    assert!(beginning.allows("get_") && beginning.allows("get_x"));
    assert!(!beginning.allows("get") && !beginning.allows("forget_x"));
    assert!(server(&["*"]).allows("anything"));
    assert!(!server(&[]).allows("anything"));
}
