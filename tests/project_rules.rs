//! The project's own rules reach the model on every call, because a rule that
//! must hold every turn cannot live in the model's recollection. What is being
//! pinned here is mostly about what happens when the ordinary case does NOT
//! hold: no rules file, a rules file one directory up, a rules file too big to
//! inline.

use lattice::components::project_rules;

#[cfg(unix)]
#[path = "common/own_home.rs"]
mod own_home;

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn the_rules_file_arrives_whole() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("CLAUDE.md"),
        "# Rules\n\nComments are English. Run the formatter.\n",
    )
    .unwrap();

    let text = project_rules::fragment(dir.path(), &names(&["CLAUDE.md"]), 65_536)
        .expect("a project with rules gets a fragment");
    assert!(
        text.contains("Comments are English. Run the formatter."),
        "the rules themselves, not a reminder to read them: {text}"
    );
    assert!(
        text.contains("They bind you"),
        "and their standing is stated: {text}"
    );
}

#[test]
fn a_project_that_wrote_nothing_down_says_nothing() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("README.md"), "not a rules file").unwrap();
    assert!(
        project_rules::fragment(dir.path(), &names(project_rules::DEFAULT_FILES), 65_536).is_none(),
        "no rules, no fragment — an empty heading would be worse than silence"
    );
}

#[test]
fn an_empty_rules_file_is_the_same_as_none() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("AGENTS.md"), "   \n\n").unwrap();
    assert!(
        project_rules::fragment(dir.path(), &names(&["AGENTS.md"]), 65_536).is_none(),
        "whitespace is not a rule"
    );
}

/// Started in a subdirectory — which is where people actually start things.
#[test]
fn the_search_walks_up_to_the_project_root() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("CLAUDE.md"), "the root rules").unwrap();
    let deep = dir.path().join("src/components");
    std::fs::create_dir_all(&deep).unwrap();

    let text = project_rules::fragment(&deep, &names(&["CLAUDE.md"]), 65_536)
        .expect("found by walking up");
    assert!(text.contains("the root rules"), "{text}");
}

/// The nearest one wins: a subdirectory that states its own rules is more
/// specific than the root's, and walking past it would be wrong.
#[test]
fn the_nearest_rules_file_wins() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("CLAUDE.md"), "the root rules").unwrap();
    let deep = dir.path().join("subproject");
    std::fs::create_dir_all(&deep).unwrap();
    std::fs::write(deep.join("CLAUDE.md"), "the nearer rules").unwrap();

    let text = project_rules::fragment(&deep, &names(&["CLAUDE.md"]), 65_536).unwrap();
    assert!(text.contains("the nearer rules"), "{text}");
    assert!(
        !text.contains("the root rules"),
        "and only that one: {text}"
    );
}

/// Both conventional names, when a project keeps both.
#[test]
fn both_names_are_read_when_both_exist() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("CLAUDE.md"), "from claude").unwrap();
    std::fs::write(dir.path().join("AGENTS.md"), "from agents").unwrap();

    let text =
        project_rules::fragment(dir.path(), &names(project_rules::DEFAULT_FILES), 65_536).unwrap();
    assert!(
        text.contains("from claude") && text.contains("from agents"),
        "{text}"
    );
    // Each is labelled, so a rule can be traced back to the file it came from
    assert!(
        text.contains("--- CLAUDE.md ---") && text.contains("--- AGENTS.md ---"),
        "{text}"
    );
}

/// Too big to inline. Half a rules file in the prompt is worse than none —
/// the agent would follow the first half and never learn there was a second.
/// But silence would read as "this project has no rules", which is the one
/// wrong thing to say, so the file is named instead.
#[test]
fn a_rules_file_too_large_is_named_rather_than_truncated() {
    let dir = tempfile::tempdir().unwrap();
    let big = "x".repeat(2000);
    std::fs::write(dir.path().join("CLAUDE.md"), &big).unwrap();

    let text = project_rules::fragment(dir.path(), &names(&["CLAUDE.md"]), 1000).unwrap();
    assert!(
        !text.contains(&big),
        "not inlined, and not half-inlined either"
    );
    assert!(text.contains("CLAUDE.md"), "but named: {text}");
    assert!(text.contains("too large"), "and the reason given: {text}");
    assert!(text.contains("2000 bytes"), "with the size: {text}");
}

/// A rules file opens with `# Project`, and the prompt around it also uses
/// level-one headings. Left alone, the file's own heading becomes a sibling of
/// the prompt's, and everything printed afterwards reads as belonging to the
/// file's last section. So included headings are pushed down — except inside
/// fenced code, where a leading `#` is a shell comment and mangling it would
/// corrupt an instruction rather than nest it.
#[test]
fn included_headings_are_pushed_below_the_prompts_own() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("CLAUDE.md"),
        "# Project\n\n## Build\n\n```sh\n# not a heading\ncargo test\n```\n\n# Rules\n",
    )
    .unwrap();

    let text = project_rules::fragment(dir.path(), &names(&["CLAUDE.md"]), 65_536).unwrap();
    assert!(text.contains("\n### Project"), "demoted two levels: {text}");
    assert!(
        text.contains("\n#### Build"),
        "and so is the next level: {text}"
    );
    assert!(
        text.contains("\n### Rules"),
        "including one after a code block: {text}"
    );
    assert!(
        text.contains("\n# not a heading"),
        "a shell comment inside a fence is left exactly as written: {text}"
    );
    // And the file's own top-level headings are gone from the top level, so
    // they cannot become siblings of "# Who you are" and adopt what follows.
    assert!(!text.contains("\n# Project"), "no longer top level: {text}");
    assert!(!text.contains("\n# Rules"), "no longer top level: {text}");
}

/// The rules file is usually named after — and often written to — whichever
/// agent read it last. Following it is the point; answering to its name is not.
#[test]
fn the_rules_do_not_hand_over_a_name() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("CLAUDE.md"),
        "Claude has full authority over implementation.",
    )
    .unwrap();
    let text = project_rules::fragment(dir.path(), &names(&["CLAUDE.md"]), 65_536).unwrap();
    assert!(
        text.contains("the name is not yours to take"),
        "the rules bind, the name does not: {text}"
    );
}

/// A project below `root`, with a file next to it that is not part of it.
#[cfg(unix)]
fn project_beside_a_private_file(root: &std::path::Path) -> std::path::PathBuf {
    let project = root.join("project");
    std::fs::create_dir_all(project.join("docs")).unwrap();
    std::fs::write(root.join("private.txt"), "not the project's").unwrap();
    std::fs::write(project.join("docs/rules.md"), "the shared rules").unwrap();
    project
}

#[cfg(unix)]
#[test]
fn a_link_out_of_the_project_is_named_and_not_read() {
    let root = tempfile::tempdir().unwrap();
    let project = project_beside_a_private_file(root.path());
    for (target, inside) in [
        (root.path().join("private.txt"), project.clone()),
        ("../private.txt".into(), project.clone()),
        // Reached in two steps, the first of which stays inside
        ("docs/step".into(), project.clone()),
    ] {
        let link = inside.join("CLAUDE.md");
        let _ = std::fs::remove_file(&link);
        let _ = std::fs::remove_file(project.join("docs/step"));
        std::os::unix::fs::symlink("../../private.txt", project.join("docs/step")).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        for repository in [false, true] {
            if repository {
                std::fs::create_dir(project.join(".git")).unwrap();
            }
            let text = project_rules::fragment(&project, &names(&["CLAUDE.md"]), 65_536).unwrap();
            assert!(!text.contains("not the project's"), "{target:?}: {text}");
            assert!(text.contains("CLAUDE.md links to a file outside"), "{text}");
        }
        std::fs::remove_dir(project.join(".git")).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn a_link_within_the_project_is_followed() {
    let root = tempfile::tempdir().unwrap();
    let project = project_beside_a_private_file(root.path());
    std::os::unix::fs::symlink("docs/rules.md", project.join("AGENTS.md")).unwrap();
    let read = |from: &std::path::Path| {
        project_rules::fragment(from, &names(&["AGENTS.md"]), 65_536).unwrap()
    };
    assert!(read(&project).contains("the shared rules"));

    // A package's rules may be the repository's, one level up — which is only
    // the same project because there is a repository
    let package = project.join("package");
    std::fs::create_dir(&package).unwrap();
    std::os::unix::fs::symlink("../docs/rules.md", package.join("AGENTS.md")).unwrap();
    assert!(!read(&package).contains("the shared rules"));
    std::fs::create_dir(project.join(".git")).unwrap();
    assert!(read(&package).contains("the shared rules"));
}

#[cfg(unix)]
#[test]
fn a_link_into_the_repository_s_own_records_is_not_read() {
    let root = tempfile::tempdir().unwrap();
    let project = project_beside_a_private_file(root.path());
    std::fs::create_dir(project.join(".git")).unwrap();
    std::fs::write(project.join(".git/config"), "url = with a credential").unwrap();
    std::os::unix::fs::symlink(".git/config", project.join("CLAUDE.md")).unwrap();
    let text = project_rules::fragment(&project, &names(&["CLAUDE.md"]), 65_536).unwrap();
    assert!(!text.contains("with a credential"), "{text}");
}

/// Some people keep their home directory in Git. What they download into it is
/// not part of that repository.
#[cfg(unix)]
#[test]
fn a_repository_in_the_home_directory_does_not_widen_a_project() {
    if own_home::ran_in_own_home() {
        return;
    }
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    std::fs::create_dir(home.join(".git")).unwrap();
    let project = project_beside_a_private_file(&home);
    std::os::unix::fs::symlink("../private.txt", project.join("CLAUDE.md")).unwrap();
    let text = project_rules::fragment(&project, &names(&["CLAUDE.md"]), 65_536).unwrap();
    assert!(!text.contains("not the project's"), "{text}");
}

/// Leaving rules out silently would look like following them.
#[cfg(unix)]
#[test]
fn the_person_is_told_once_about_every_rules_file_left_out() {
    use lattice::{AssemblyManifest, ComponentInstance, Kernel, KernelOptions};
    let root = tempfile::tempdir().unwrap();
    let project = project_beside_a_private_file(root.path());
    let notices = |project: &std::path::Path| {
        let config = serde_json::json!({"from": project});
        let instance = ComponentInstance::new(project_rules::NAME, Some(config));
        let assembly = AssemblyManifest {
            instances: [("rules".to_string(), instance)].into(),
            wires: Vec::new(),
        };
        let registry = [(project_rules::NAME.to_string(), project_rules::manifest())].into();
        let factory: lattice::Factory =
            Box::new(|c| Box::new(project_rules::ProjectRules::from_config(c)));
        let mut factories = [(project_rules::NAME.to_string(), factory)].into();
        let options = KernelOptions::default();
        let mut kernel = Kernel::start(&assembly, &registry, &mut factories, options).unwrap();
        let (tell, told) = std::sync::mpsc::channel();
        kernel.set_notice_handler(move |_, payload| {
            let _ = tell.send(payload["note"].as_str().unwrap().to_string());
        });
        kernel.run_until_quiescent().unwrap();
        kernel.shutdown();
        told.try_iter().collect::<Vec<_>>()
    };
    std::fs::write(project.join("CLAUDE.md"), "the project's own").unwrap();
    assert!(notices(&project).is_empty());

    std::fs::remove_file(project.join("CLAUDE.md")).unwrap();
    for name in ["CLAUDE.md", "AGENTS.md"] {
        std::os::unix::fs::symlink("../private.txt", project.join(name)).unwrap();
    }
    let told = notices(&project);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("CLAUDE.md and AGENTS.md"), "{told:?}");
}
