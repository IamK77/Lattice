use super::*;

fn parsed(args: &[&str]) -> Result<Task, String> {
    parse(args.iter().map(OsString::from).collect())
}

#[test]
fn options_stand_before_or_after_the_source() {
    let wanted = || Wanted {
        source: "https://example.com/a".into(),
        path: Some("skills/one".into()),
        reference: Some("v1".into()),
        project: true,
    };
    for args in [
        "add https://example.com/a --path skills/one --ref v1 --project",
        "add --project --ref=v1 --path=skills/one https://example.com/a",
    ] {
        let args: Vec<_> = args.split(' ').collect();
        assert_eq!(parsed(&args), Ok(Task::Add(wanted())));
    }
    let source = "./a b".to_string();
    let only = Wanted {
        source,
        ..Wanted::default()
    };
    assert_eq!(parsed(&["add", "./a b"]), Ok(Task::Add(only)));
}

#[test]
fn what_is_not_understood_is_refused() {
    for args in [
        &["add"][..],
        &["add", "a", "b"],
        &["add", "a", "--path"],
        &["add", "a", "--path=x", "--path=y"],
        &["add", "a", "--project", "--project"],
        &["add", "a", "--project=yes"],
        &["add", "a", "--force"],
        &["add", "-x"],
        &["list", "a"],
        &["update"],
        &["update", "--all"],
        &["remove", "a", "b"],
        &["install", "a"],
    ] {
        assert!(parsed(args).is_err(), "{args:?}");
    }
    assert_eq!(parsed(&[]), Ok(Task::Help));
    assert_eq!(parsed(&["update", "a"]), Ok(Task::Update("a".into())));
}
