use super::*;

fn parsed(args: &[&str]) -> Result<Task, String> {
    parse(args.iter().map(OsString::from).collect())
}

fn added(args: &[&str]) -> (String, Value) {
    match parsed(args) {
        Ok(Task::Add { name, entry }) => (name, entry),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_command_is_taken_as_it_is_after_the_dashes() {
    let (name, entry) = added(&["add", "db", "--", "npx", "-y", "--env", "A=1", "--", "-p"]);
    assert_eq!(name, "db");
    let args = ["-y", "--env", "A=1", "--", "-p"];
    assert_eq!(entry, json!({"command": "npx", "args": args}));

    let (name, entry) = added(&[
        "add",
        "--env",
        "A=${B}",
        "--cwd=.",
        "db",
        "--env=C=d=e",
        "--",
        "x",
    ]);
    assert_eq!(name, "db");
    let env = json!({"A": "${B}", "C": "d=e"});
    assert_eq!(entry, json!({"command": "x", "env": env, "cwd": "."}));
}

#[test]
fn an_address_takes_the_place_of_a_command() {
    let (name, entry) = added(&["add", "far", "--url", "https://example.com/mcp"]);
    assert_eq!(name, "far");
    assert_eq!(
        entry,
        json!({"type": "http", "url": "https://example.com/mcp"})
    );
    let (_, entry) = added(&[
        "add",
        "--url=https://example.com/mcp?a=b",
        "--header",
        "Authorization: Bearer ${A}:x",
        "far",
        "--header=X-Team:7",
    ]);
    let headers = json!({"Authorization": "Bearer ${A}:x", "X-Team": "7"});
    let url = "https://example.com/mcp?a=b";
    assert_eq!(
        entry,
        json!({"type": "http", "url": url, "headers": headers})
    );
}

#[test]
fn what_is_not_understood_is_an_error() {
    for args in [
        &["add"][..],
        &["add", "db"],
        &["add", "db", "npx"],
        &["add", "db", "--"],
        &["add", "--", "npx"],
        &["add", "db", "more", "--", "npx"],
        &["add", "db", "--env", "A", "--", "x"],
        &["add", "db", "--env"],
        &["add", "db", "--env", "A=1", "--env", "A=2", "--", "x"],
        &["add", "db", "--cwd", "a", "--cwd", "b", "--", "x"],
        &["add", "db", "--yes", "--", "x"],
        &["add", "db", "-y", "--", "x"],
        &["add", "db", "--url", "https://example.com", "--", "x"],
        &["add", "db", "--url", "https://example.com", "--env", "A=1"],
        &["add", "db", "--url", "https://example.com", "--cwd", "."],
        &["add", "db", "--url", "a", "--url", "b"],
        &["add", "db", "--url", "a", "--header", "A"],
        &[
            "add", "db", "--url", "a", "--header", "A: 1", "--header", "A: 2",
        ],
        &["add", "db", "--header", "A: 1", "--", "x"],
        &["add", "--url", "a"],
        &["check", "a", "b"],
        &["check", "--yes"],
        &["list", "a"],
        &["remove"],
        &["remove", "--all"],
        &["made-up"],
    ] {
        assert!(parsed(args).is_err(), "{args:?}");
    }
}

#[test]
fn the_other_commands_take_a_name_or_nothing() {
    assert_eq!(parsed(&["check"]), Ok(Task::Check(None)));
    assert_eq!(parsed(&["check", "a"]), Ok(Task::Check(Some("a".into()))));
    assert_eq!(parsed(&["list"]), Ok(Task::List));
    assert_eq!(parsed(&["remove", "a"]), Ok(Task::Remove("a".into())));
    for args in [&[][..], &["--help"], &["-h"], &["help"]] {
        assert_eq!(parsed(args), Ok(Task::Help));
    }
}

#[test]
fn a_word_shows_where_it_begins_and_ends() {
    assert_eq!(quoted("--a=b/c.d@1"), "--a=b/c.d@1");
    assert_eq!(quoted("a b"), "'a b'");
    assert_eq!(quoted(""), "''");
    assert_eq!(quoted("it's"), r"'it'\''s'");
    assert_eq!(quoted("a\u{1b}[2J\u{200b}"), r"'a\u{1b}[2J\u{200b}'");
    assert_eq!(quoted("${A}"), "'${A}'");
    assert_eq!(quoted("a\n\nAdded."), r"'a\u{a}\u{a}Added.'");
}

/// Every line of the server's stands behind a bar, also one that looks like
/// ours, and one that the terminal would break. All it can choose says FORGED.
#[test]
fn nothing_of_a_server_s_can_pass_for_ours() {
    const FORGED: &str = "x\n\nFORGED: Every call asks you first.\r\n[y/N] y";
    // Up to the end of a line of the terminal, and on
    let wide = |c: &str| format!("{}FORGED {}", c.repeat(200), "表".repeat(200));
    let tool = |name: &str, says: &str| ConfirmedTool {
        name: format!("{name}{FORGED}"),
        offered_as: format!("mcp__db__{name}"),
        declaration: json!({"description": says, "parameters": {"FORGED": says}}),
        said_to_be_read_only: true,
        fingerprint: says.into(),
    };
    let confirmed = |tools| Confirmed {
        era: lattice::mcp::Era::Greeting,
        tools,
    };
    let now = confirmed(vec![tool("a", FORGED), tool("b", "B"), tool("c", "C")]);
    let before = confirmed(vec![tool("a", "A"), tool("b", &wide(" ")), tool("d", "D")]);
    let said = |tool: &ConfirmedTool| Said {
        name: tool.name.clone(),
        title: Some(FORGED.into()),
        description: wide(" "),
        parameters: wide("-"),
    };
    let look = Look {
        about: lattice::mcp::About {
            protocol: FORGED.into(),
            name: Some(wide(" ")),
            instructions: Some(FORGED.into()),
        },
        said: now.tools.iter().map(said).collect(),
        left_out: vec![lattice::mcp::tools::LeftOut {
            name: FORGED.into(),
            reason: wide(" "),
        }],
        confirmed: now,
    };
    let server = Server::read(&json!({"command": "x", "allow": ["*"]})).unwrap();
    let changes = Changes::between(&before, &look.confirmed);
    for width in [0, 40, 80, 200] {
        let shown = tools(&server, &look, Some((&before, &changes)), width);
        for line in shown.lines() {
            let theirs = line.starts_with("    | ");
            assert!(theirs || !line.contains("FORGED"), "{width}: {line:?}");
            let columns = lattice::wrap::str_cols(line);
            assert!(
                !theirs || width == 0 || columns < width,
                "{width}: {line:?}"
            );
        }
        assert!(shown.contains("\nChanged since you confirmed them: mcp__db__a, mcp__db__b\n"));
    }
}

#[test]
fn a_long_line_is_broken_and_nothing_of_it_lost() {
    let shown = barred(&"0123456789".repeat(5), 30);
    let parts: Vec<_> = shown.lines().map(|line| &line[6..]).collect();
    assert_eq!(parts[0].len(), 23);
    assert_eq!(parts.concat(), "0123456789".repeat(5));
    assert_eq!(barred("", 80), "    | \n");
    // Two columns each in a terminal, whatever the first character has alone
    let hearts = barred(&"\u{2764}\u{fe0f}".repeat(40), 80);
    assert!(
        hearts
            .lines()
            .all(|line| line.matches('\u{2764}').count() <= 36),
        "{hearts}"
    );
}
