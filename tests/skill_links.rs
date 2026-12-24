//! Skills come with a repository, and a link in one can name any file on this
//! machine. What the project offers has to be the project's.
#![cfg(unix)]

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use lattice::components::skill_library::{self, SkillConsumer, SkillInstaller};
use lattice::core_events as ce;
use lattice::{
    AssemblyManifest, Component, ComponentInstance, ComponentManifest, Ctx, EventDraft,
    EventEnvelope, Factory, Kernel, KernelOptions, PortDecl, Wire,
};

const CHILD: &str = "LATTICE_SKILL_LINKS_TEST";

/// Run the calling test again in `project`, which is where skills are looked
/// for. `None` in the parent, once that has passed.
fn started_in(name: &str, prepare: impl Fn(&Path)) -> Option<PathBuf> {
    if std::env::var(CHILD).as_deref() == Ok(name) {
        return Some(std::env::current_dir().unwrap());
    }
    let base = tempfile::tempdir().unwrap();
    let project = base.path().join("project");
    std::fs::create_dir_all(project.join(".claude/skills")).unwrap();
    prepare(&project);
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env("HOME", base.path().join("home"))
        .env(CHILD, name)
        .current_dir(&project)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{said}\n{errors}");
    assert!(said.contains("1 passed; 0 failed"), "{said}");
    None
}

fn write_skill(directory: &Path, name: &str, body: &str) {
    let skill = directory.join(name);
    std::fs::create_dir_all(&skill).unwrap();
    let text = format!("---\nname: {name}\ndescription: About {body}.\n---\n{body}\n");
    std::fs::write(skill.join("SKILL.md"), text).unwrap();
    std::fs::write(skill.join("notes.md"), format!("notes on {body}")).unwrap();
}

struct Driver;
impl Component for Driver {
    fn handle(&mut self, _: &str, _: &EventEnvelope, _: &mut Ctx) {}
}

/// Everything a library with these directories says about a skill: its line in
/// the prompt, its place in the menu, and the answers to loading it, to loading
/// a file of it, and to `/name`.
fn told(dirs: Value, skill: &str) -> String {
    let driver = ComponentManifest {
        name: "driver".into(),
        outputs: vec![
            PortDecl::new("call", &[ce::TOOL_EXEC_STARTED]),
            PortDecl::new("user", &[ce::USER_MESSAGE]),
        ],
        ..Default::default()
    };
    let config = json!({"dirs": dirs});
    let assembly = AssemblyManifest {
        instances: [
            ("driver".to_string(), ComponentInstance::new("driver", None)),
            (
                "skills".to_string(),
                ComponentInstance::new(skill_library::CONSUMER, Some(config)),
            ),
        ]
        .into(),
        wires: vec![
            Wire::new("driver.call", "skills.execute"),
            Wire::new("driver.user", "skills.input"),
        ],
    };
    let registry = [
        ("driver".to_string(), driver),
        (
            skill_library::CONSUMER.to_string(),
            skill_library::consumer_manifest(),
        ),
    ];
    let library: Factory = Box::new(|c| Box::new(SkillConsumer::from_config(c)));
    let mut factories = [
        (
            "driver".to_string(),
            Box::new(|_: Option<&Value>| Box::new(Driver) as Box<dyn Component>) as Factory,
        ),
        (skill_library::CONSUMER.to_string(), library),
    ]
    .into();
    let options = KernelOptions::default();
    let mut kernel = Kernel::start(&assembly, &registry.into(), &mut factories, options).unwrap();
    for arguments in [
        json!({"name": skill}),
        json!({"name": skill, "file": "notes.md"}),
    ] {
        let call = json!({"call": "c", "tool": "LoadSkill", "arguments": arguments});
        kernel
            .injector("driver")
            .emit("call", EventDraft::new(ce::TOOL_EXEC_STARTED, &[], call));
    }
    let message = json!({"text": format!("/{skill}")});
    kernel
        .injector("driver")
        .emit("user", EventDraft::new(ce::USER_MESSAGE, &[], message));
    kernel.run_until_quiescent().unwrap();
    let mut said: Vec<String> = kernel
        .log()
        .replay(1)
        .unwrap()
        .iter()
        .filter(|e| e.source == "skills")
        .map(|e| e.payload.to_string())
        .collect();
    kernel.shutdown();
    let dirs: Vec<String> = serde_json::from_value(dirs).unwrap();
    said.push(skill_library::listing_prompt(&dirs).unwrap_or_default());
    said.join("\n")
}

#[test]
fn a_skill_that_links_out_of_the_project_is_not_read() {
    let name = "a_skill_that_links_out_of_the_project_is_not_read";
    let prepared = started_in(name, |project| {
        let private = project.with_file_name("private");
        write_skill(&private, "folder", "private matters");
        write_skill(&private, "text", "private matters");
        write_skill(&private, "library", "private matters");
        let skills = project.join(".claude/skills");
        symlink("../../../private/folder", skills.join("folder")).unwrap();
        std::fs::create_dir(skills.join("text")).unwrap();
        symlink(private.join("text/SKILL.md"), skills.join("text/SKILL.md")).unwrap();
        std::fs::write(skills.join("text/notes.md"), "private matters").unwrap();
        std::fs::create_dir(project.join(".agents")).unwrap();
        symlink("../../private", project.join(".agents/skills")).unwrap();
    });
    let Some(project) = prepared else { return };
    let absolute = project.join(".agents/skills");
    for repository in [false, true] {
        if repository {
            std::fs::create_dir(".git").unwrap();
        }
        for (dirs, skill) in [
            (json!(skill_library::default_dirs()), "folder"),
            (json!(skill_library::default_dirs()), "text"),
            (json!(skill_library::default_dirs()), "library"),
            (json!([".claude/../.agents/skills"]), "library"),
            (json!([absolute]), "library"),
        ] {
            let told = told(dirs.clone(), skill);
            assert!(!told.contains("private matters"), "{dirs} {skill}: {told}");
            assert!(told.contains("links to a file outside"), "{told}");
        }
    }
}

/// Sharing one folder between two conventions is common.
#[test]
fn a_skill_that_links_within_the_project_is_read() {
    let name = "a_skill_that_links_within_the_project_is_read";
    let prepared = started_in(name, |project| {
        write_skill(&project.join("shared"), "folder", "shared matters");
        symlink("../../shared/folder", project.join(".claude/skills/folder")).unwrap();
    });
    if prepared.is_none() {
        return;
    }
    let told = told(json!(skill_library::default_dirs()), "folder");
    assert_eq!(told.matches("shared matters\\n").count(), 2, "{told}");
    assert!(told.contains("notes on shared matters"), "{told}");
    assert!(told.contains("- folder: About shared matters."), "{told}");
}

/// Somebody who names a library outside the project has chosen what is in it.
#[test]
fn a_library_that_the_assembly_names_elsewhere_may_link_anywhere() {
    let name = "a_library_that_the_assembly_names_elsewhere_may_link_anywhere";
    let prepared = started_in(name, |project| {
        let base = project.parent().unwrap();
        write_skill(&base.join("code"), "mine", "my matters");
        std::fs::create_dir(base.join("library")).unwrap();
        symlink("../code/mine", base.join("library/mine")).unwrap();
    });
    let Some(project) = prepared else { return };
    let absolute = project.with_file_name("library");
    for dirs in [json!([absolute]), json!(["../library"])] {
        let told = told(dirs, "mine");
        assert!(told.contains("- mine: About my matters."), "{told}");
        assert!(told.contains("notes on my matters"), "{told}");
    }
}

/// The answer of an installer that is given this library.
fn installed(library: Value, source: &Path) -> Value {
    let driver = ComponentManifest {
        name: "driver".into(),
        outputs: vec![PortDecl::new("call", &[ce::TOOL_EXEC_STARTED])],
        ..Default::default()
    };
    let instance = |name: &str, config| ComponentInstance::new(name, config);
    let assembly = AssemblyManifest {
        instances: [
            ("driver".to_string(), instance("driver", None)),
            (
                "installer".to_string(),
                instance(
                    skill_library::INSTALLER,
                    Some(json!({"installDir": library})),
                ),
            ),
        ]
        .into(),
        wires: vec![Wire::new("driver.call", "installer.execute")],
    };
    let registry = [
        ("driver".to_string(), driver),
        (
            skill_library::INSTALLER.to_string(),
            skill_library::installer_manifest(),
        ),
    ];
    let installer: Factory = Box::new(|c| Box::new(SkillInstaller::from_config(c)));
    let mut factories = [
        (
            "driver".to_string(),
            Box::new(|_: Option<&Value>| Box::new(Driver) as Box<dyn Component>) as Factory,
        ),
        (skill_library::INSTALLER.to_string(), installer),
    ]
    .into();
    let options = KernelOptions::default();
    let mut kernel = Kernel::start(&assembly, &registry.into(), &mut factories, options).unwrap();
    let arguments = json!({"source": source, "reason": "a test"});
    let call = json!({"call": "c", "tool": "InstallSkill", "arguments": arguments});
    kernel
        .injector("driver")
        .emit("call", EventDraft::new(ce::TOOL_EXEC_STARTED, &[], call));
    kernel.run_until_quiescent().unwrap();
    let events = kernel.log().replay(1).unwrap();
    kernel.shutdown();
    let answer = events
        .iter()
        .find(|e| e.event_type == ce::TOOL_EXEC_COMPLETED);
    answer.unwrap().payload.clone()
}

/// Also where the folder that the link leads to is not there yet.
#[test]
fn nothing_is_installed_through_a_link_out_of_the_project() {
    let name = "nothing_is_installed_through_a_link_out_of_the_project";
    let prepared = started_in(name, |project| {
        let base = project.parent().unwrap();
        write_skill(base, "sample", "samples");
        std::fs::create_dir_all(base.join("private/.staging")).unwrap();
        std::fs::write(base.join("private/.staging/mine"), "mine").unwrap();
        std::fs::create_dir(project.join(".agents")).unwrap();
        symlink("../../private", project.join(".agents/skills")).unwrap();
        symlink("../private", project.join(".lattice")).unwrap();
        symlink("../new", project.join("new")).unwrap();
        std::fs::create_dir_all(project.join("shared")).unwrap();
        symlink("shared", project.join("inside")).unwrap();
        std::fs::create_dir(project.join(".git")).unwrap();
        symlink(".git", project.join("git")).unwrap();
    });
    let Some(project) = prepared else { return };
    let base = project.parent().unwrap().to_path_buf();
    let sample = base.join("sample");
    for library in [
        json!(".agents/skills"),
        json!("./.lattice/skills"),
        json!(".claude/../.agents/skills"),
        json!(project.join(".agents/skills")),
        json!("new"),
        json!("new/below"),
        json!("git/skills"),
    ] {
        let answer = installed(library.clone(), &sample);
        assert_eq!(answer["status"], "error", "{library}: {answer}");
        let told = answer["error"]["message"].to_string();
        assert!(told.contains("outside this project"), "{library}: {told}");
    }
    let left: Vec<_> = std::fs::read_dir(base.join("private")).unwrap().collect();
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(base.join("private/.staging/mine").is_file());
    assert!(!base.join("new").exists());
    assert!(std::fs::read_dir(".git").unwrap().next().is_none());

    for (library, place) in [
        (json!("inside/skills"), project.join("shared/skills")),
        (json!(base.join("private")), base.join("private")),
        (json!("../private/own"), base.join("private/own")),
    ] {
        let answer = installed(library.clone(), &sample);
        assert_eq!(answer["status"], "ok", "{library}: {answer}");
        assert!(place.join("sample/SKILL.md").is_file(), "{library}");
    }
}
