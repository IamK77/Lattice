use super::*;

fn read(args: &[&str]) -> Result<Args, String> {
    parse(args.iter().map(OsString::from).collect())
}

fn words(command: &str) -> Vec<String> {
    command.split(' ').map(str::to_string).collect()
}

#[test]
fn options_are_read_in_any_order_and_either_form() {
    let all = Args {
        task: Some("do it".into()),
        format: Format::Json,
        from: Resume::Named("yesterday".into()),
        run: Unattended {
            write: true,
            network: true,
            commands: Commands::StartingWith(vec![words("cargo test"), words("git diff")]),
            tools: vec!["mcp__db__query".into()],
            max_tool_rounds: NonZeroUsize::new(3),
            ignore_project: true,
        },
    };
    let apart = [
        "-p",
        "do it",
        "--allow",
        "write",
        "--allow",
        "network",
        "--allow",
        "run:cargo test",
        "--allow",
        "run:git 'diff'",
        "--allow",
        "tool:mcp__db__query",
        "--output",
        "json",
        "--resume",
        "yesterday",
        "--max-tool-rounds",
        "3",
        "--ignore-project",
    ];
    assert_eq!(read(&apart).unwrap(), all);
    let joined = [
        "--ignore-project",
        "--max-tool-rounds=3",
        "--resume=yesterday",
        "--output=json",
        "--allow=run:cargo test",
        "--allow=run:git diff",
        "--allow=network",
        "--allow=tool:mcp__db__query",
        "--allow=write",
        "--print=do it",
    ];
    assert_eq!(read(&joined).unwrap(), all);
}

#[test]
fn the_least_is_the_default() {
    let args = read(&["-p"]).unwrap();
    assert_eq!(args.task, None);
    assert_eq!(args.format, Format::Text);
    assert_eq!(args.from, Resume::Fresh);
    assert_eq!(args.run, Unattended::default());
    assert_eq!(args.run.commands, Commands::None);
}

#[test]
fn a_task_may_look_like_anything_after_an_equals_sign() {
    for task in ["--allow run", "-", "a=b", "=", ""] {
        let args = read(&[&format!("-p={task}")]).unwrap();
        assert_eq!(args.task.as_deref(), Some(task));
    }
}

/// A script passes on the title of somebody's pull request.
#[test]
fn a_task_from_somewhere_else_cannot_be_an_option() {
    for task in [
        "--allow=run",
        "--resume=x",
        "-c",
        "-p",
        "--ignore-project",
        "-",
    ] {
        for before in [&[][..], &["--output", "json"]] {
            let args = [before, &["-p", task], &["--allow", "network"]].concat();
            let problem = read(&args).unwrap_err();
            assert!(problem.contains("right after -p"), "{task}: {problem}");
        }
    }
    let args = read(&["--allow", "write", "-p"]).unwrap();
    assert!(args.task.is_none() && args.run.write);
}

#[test]
fn allowing_every_command_is_not_narrowed_by_a_prefix() {
    for order in [["run", "run:echo"], ["run:echo", "run"]] {
        let args = read(&["-p", "x", "--allow", order[0], "--allow", order[1]]).unwrap();
        assert_eq!(args.run.commands, Commands::Any);
    }
}

#[test]
fn a_prefix_has_to_be_the_beginning_of_one_plain_command() {
    for command in [
        "", " ", "a; b", "a | b", "a &", "a > b", "$(a)", "a $B", "A=1 b", "'a", "a*",
    ] {
        let allow = format!("run:{command}");
        assert!(
            read(&["-p", "x", "--allow", &allow]).is_err(),
            "{command:?}"
        );
    }
}

/// The other tools have permissions of their own, which say more.
#[test]
fn only_tools_of_servers_are_allowed_by_name() {
    for tool in ["", "Run", "Write", "mcp", "db/query"] {
        let allow = format!("tool:{tool}");
        assert!(read(&["-p", "x", "--allow", &allow]).is_err(), "{tool:?}");
    }
}

#[test]
fn the_terminal_keeps_its_own_options() {
    let meant = |args: &[&str]| meant(&args.iter().map(OsString::from).collect::<Vec<_>>());
    for args in [
        &[][..],
        &["-c"],
        &["--resume"],
        &["--resume", "x"],
        &["serve"],
        &["--help"],
    ] {
        assert!(!meant(args), "{args:?}");
    }
    for args in [
        &["-p"][..],
        &["-p=x"],
        &["--print", "x"],
        &["-c", "-p", "x"],
        &["--resume", "x", "-p"],
        &["--allow", "write", "-p", "x"],
        &["--output=json"],
    ] {
        assert!(meant(args), "{args:?}");
    }
    // A name after an option of another command is that command's
    assert!(!meant(&["--recover", "-p"]));
}
