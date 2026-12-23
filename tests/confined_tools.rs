//! The tools of an assembly that keeps them to one directory: what counts is
//! where a path leads. And settings that cannot be read, which must not lift
//! the restriction they were written for.
#![cfg(unix)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use lattice::components::{fs_tools, search_tools, shell_tools};
use lattice::core_events as ce;
use lattice::{
    AssemblyManifest, Component, ComponentInstance, ComponentManifest, Ctx, EventDraft,
    EventEnvelope, Factory, Kernel, KernelOptions, PortDecl, Wire,
};

struct Driver;
impl Component for Driver {
    fn handle(&mut self, _: &str, _: &EventEnvelope, _: &mut Ctx) {}
}

/// A directory the tools are kept to, beside one that is none of their business.
struct Place {
    _temporary: tempfile::TempDir,
    root: PathBuf,
    outside: PathBuf,
    calls: usize,
}

impl Place {
    fn new() -> Self {
        let temporary = tempfile::tempdir().unwrap();
        // Free of links, so that a test can name the same place in two ways
        let base = temporary.path().canonicalize().unwrap();
        let (root, outside) = (base.join("work"), base.join("outside"));
        for directory in [&root.join("src"), &outside] {
            std::fs::create_dir_all(directory).unwrap();
        }
        std::fs::write(root.join("src/lib.rs"), "needle\n").unwrap();
        std::fs::write(outside.join("private.txt"), "needle, not yours\n").unwrap();
        Self {
            _temporary: temporary,
            root,
            outside,
            calls: 0,
        }
    }

    fn link(&self, name: &str, target: impl AsRef<Path>) {
        std::os::unix::fs::symlink(target, self.root.join(name)).unwrap();
    }

    fn kernel(&self) -> Kernel {
        self.configured(json!({"root": self.root}), None)
    }

    /// The four tool components, each with this configuration.
    fn configured(&self, config: Value, ledger: Option<PathBuf>) -> Kernel {
        let driver = ComponentManifest {
            name: "driver".into(),
            outputs: vec![PortDecl::new("out", &[ce::TOOL_EXEC_STARTED])],
            ..Default::default()
        };
        let tools: [(ComponentManifest, Factory); 4] = [
            (
                fs_tools::reader_manifest(),
                Box::new(|c| Box::new(fs_tools::FsReader::from_config(c))),
            ),
            (
                fs_tools::writer_manifest(),
                Box::new(|c| Box::new(fs_tools::FsWriter::from_config(c))),
            ),
            (
                search_tools::manifest(),
                Box::new(|c| Box::new(search_tools::SearchTools::from_config(c))),
            ),
            (
                shell_tools::manifest(),
                Box::new(|c| Box::new(shell_tools::ShellTools::from_config(c))),
            ),
        ];
        let mut registry = HashMap::from([("driver".to_string(), driver)]);
        let mut factories: HashMap<String, Factory> = HashMap::new();
        factories.insert("driver".into(), Box::new(|_| Box::new(Driver)));
        let mut instances =
            HashMap::from([("driver".to_string(), ComponentInstance::new("driver", None))]);
        let mut wires = Vec::new();
        for (manifest, factory) in tools {
            let name = manifest.name.clone();
            // The writer alone knows about names that are read-only
            let mut config = config.clone();
            if name != fs_tools::WRITER {
                config.as_object_mut().unwrap().remove("readOnly");
            }
            instances.insert(name.clone(), ComponentInstance::new(&name, Some(config)));
            wires.push(Wire::new("driver.out", &format!("{name}.execute")));
            factories.insert(name.clone(), factory);
            registry.insert(name, manifest);
        }
        let assembly = AssemblyManifest {
            instances: instances.into_iter().collect(),
            wires,
        };
        let options = KernelOptions {
            log_file: ledger,
            ..KernelOptions::default()
        };
        Kernel::start(&assembly, &registry, &mut factories, options).unwrap()
    }

    fn call(&mut self, kernel: &mut Kernel, tool: &str, arguments: Value) -> Value {
        self.calls += 1;
        let id = format!("call-{}", self.calls);
        let request = json!({"call": id, "tool": tool, "arguments": arguments});
        kernel
            .injector("driver")
            .emit("out", EventDraft::new(ce::TOOL_EXEC_STARTED, &[], request));
        kernel.run_until_quiescent().unwrap();
        let events = kernel.log().replay(1).unwrap();
        let mut answers = events
            .into_iter()
            .filter(|e| e.event_type == ce::TOOL_EXEC_COMPLETED && e.payload["call"] == id);
        let answer = answers.next().expect("an outcome for this call").payload;
        assert!(answers.next().is_none(), "one outcome for {tool}");
        answer
    }

    fn assert_refused(&mut self, kernel: &mut Kernel, tool: &str, arguments: Value) {
        let answer = self.call(kernel, tool, arguments.clone());
        assert_eq!(answer["status"], "error", "{tool} {arguments}: {answer}");
        assert_eq!(
            answer["error"]["code"], "tool.path_refused",
            "{tool} {arguments}"
        );
        assert!(!answer.to_string().contains("not yours"), "{answer}");
    }
}

#[test]
fn a_path_into_the_directory_is_accepted_however_it_is_spelled() {
    let mut place = Place::new();
    place.link("inner", "src");
    let absolute = place.root.join("src/lib.rs");
    let around = place.root.join("../work/src/lib.rs");
    let mut kernel = place.kernel();
    for path in [
        "src/lib.rs",
        "./src/../src/lib.rs",
        "inner/lib.rs",
        absolute.to_str().unwrap(),
        around.to_str().unwrap(),
    ] {
        let read = place.call(&mut kernel, "Read", json!({"path": path}));
        assert_eq!(read["result"]["content"], "needle\n", "{path}: {read}");
    }
    // What a search returns can be read as it stands, wherever it started
    let directory = place.root.join("src");
    for path in [Value::Null, json!("src"), json!("inner"), json!(directory)] {
        let mut arguments = json!({"pattern": "needle"});
        if !path.is_null() {
            arguments["path"] = path.clone();
        }
        let found = place.call(&mut kernel, "Grep", arguments);
        let hits = found["result"]["matches"].as_array().unwrap();
        assert_eq!(hits.len(), 1, "{path}: {found}");
        assert_eq!(hits[0]["path"], "src/lib.rs", "{path}");
    }
    let written = place.root.join("src/new.rs");
    let answer = place.call(
        &mut kernel,
        "Write",
        json!({"path": written, "content": "new"}),
    );
    assert_eq!(answer["status"], "ok", "{answer}");
    assert_eq!(std::fs::read_to_string(written).unwrap(), "new");
    kernel.shutdown();
}

#[test]
fn a_path_that_leads_outside_is_refused_by_every_tool() {
    let mut place = Place::new();
    place.link("away", &place.outside);
    place.link("twice", "away");
    let beside = place.root.with_file_name("work-too");
    std::fs::create_dir(&beside).unwrap();
    std::fs::write(beside.join("private.txt"), "not yours").unwrap();
    let mut kernel = place.kernel();
    let outside = place.outside.clone();
    for directory in [
        "../outside",
        "src/../../outside",
        "away",
        "twice",
        "away/../outside",
        outside.to_str().unwrap(),
        // Its name begins like the directory's
        beside.to_str().unwrap(),
    ] {
        let file = format!("{directory}/private.txt");
        place.assert_refused(&mut kernel, "Read", json!({"path": file}));
        place.assert_refused(&mut kernel, "Ls", json!({"path": directory}));
        place.assert_refused(&mut kernel, "Write", json!({"path": file, "content": "x"}));
        let edit = json!({"path": file, "old": "not", "new": "all"});
        place.assert_refused(&mut kernel, "Edit", edit);
        place.assert_refused(&mut kernel, "Find", json!({"glob": "*", "path": directory}));
        let grep = json!({"pattern": "yours", "path": directory});
        place.assert_refused(&mut kernel, "Grep", grep);
        place.assert_refused(
            &mut kernel,
            "Run",
            json!({"command": "ls", "cwd": directory}),
        );
    }
    kernel.shutdown();
    assert_eq!(
        std::fs::read_to_string(outside.join("private.txt")).unwrap(),
        "needle, not yours\n"
    );
}

/// A write creates what is not there yet, the target of a link included.
#[test]
fn a_link_to_something_outside_that_does_not_exist_yet_is_refused() {
    let mut place = Place::new();
    let target = place.outside.join("created.txt");
    place.link("file", &target);
    place.link("step", "file");
    place.link("directory", place.outside.join("missing"));
    let mut kernel = place.kernel();
    for path in ["file", "step", "directory/created.txt"] {
        place.assert_refused(&mut kernel, "Write", json!({"path": path, "content": "x"}));
    }
    kernel.shutdown();
    assert!(!target.exists());
    assert!(!place.outside.join("missing").exists());
}

/// `Run` keeps long output in a file and names it. In a confined workspace that
/// file could not be opened.
#[test]
fn what_this_conversation_saved_can_be_read_but_not_changed() {
    let mut place = Place::new();
    let ledgers = place.outside.clone();
    let mut kernel = place.configured(
        json!({"root": place.root}),
        Some(ledgers.join("this.ledger")),
    );
    let long = "for i in $(seq 1 20000); do echo line $i; done; echo needle";
    let ran = place.call(&mut kernel, "Run", json!({"command": long}));
    let log = ran["result"]["logs"]["stdout"]["path"]
        .as_str()
        .unwrap_or_else(|| panic!("a saved log: {}", ran["result"]["logs"]))
        .to_string();
    assert!(Path::new(&log).starts_with(&ledgers), "{log}");

    let read = place.call(&mut kernel, "Read", json!({"path": log, "from": 20001}));
    assert_eq!(read["result"]["content"], "needle\n", "{read}");
    let found = place.call(
        &mut kernel,
        "Grep",
        json!({"pattern": "needle", "path": log}),
    );
    assert_eq!(found["result"]["matches"][0]["path"], json!(log), "{found}");

    place.assert_refused(&mut kernel, "Write", json!({"path": log, "content": "x"}));
    let saved = Path::new(&log).parent().unwrap().to_path_buf();
    place.assert_refused(&mut kernel, "Run", json!({"command": "ls", "cwd": saved}));
    // The conversation beside it is somebody else's
    let other = ledgers.join("other.ledger/documents");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("log.txt"), "not yours").unwrap();
    place.assert_refused(&mut kernel, "Read", json!({"path": other.join("log.txt")}));
    place.assert_refused(&mut kernel, "Find", json!({"glob": "*", "path": ledgers}));
    kernel.shutdown();
}

#[test]
fn a_command_starts_in_the_directory_or_below() {
    let mut place = Place::new();
    let mut kernel = place.kernel();
    let below = place.root.join("src");
    for (cwd, expected) in [
        (None, place.root.clone()),
        (Some(json!("src")), below.clone()),
        (Some(json!(below)), below.clone()),
    ] {
        let mut arguments = json!({"command": "pwd -P"});
        if let Some(cwd) = cwd {
            arguments["cwd"] = cwd;
        }
        let ran = place.call(&mut kernel, "Run", arguments);
        let expected = expected.to_str().unwrap();
        assert_eq!(ran["result"]["stdout"], format!("{expected}\n"), "{ran}");
        assert_eq!(ran["result"]["cwd"], expected);
    }
    kernel.shutdown();
}

#[test]
fn nothing_is_written_through_a_name_that_is_read_only() {
    let mut place = Place::new();
    for repository in [".git", "vendor/library/.git"] {
        std::fs::create_dir_all(place.root.join(repository)).unwrap();
        std::fs::write(place.root.join(repository).join("config"), "original").unwrap();
    }
    // Kept elsewhere, as some tools do
    place.link("src/.git", "../data");
    std::fs::create_dir(place.root.join("data")).unwrap();
    place.link("shortcut", ".git");
    place.link("settings", ".git/config");
    let config = json!({"root": place.root, "readOnly": [".git"]});
    let mut kernel = place.configured(config, None);
    let absolute = place.root.join(".git/config");
    for path in [
        ".git/config",
        ".GIT/config",
        ".git/hooks/pre-commit",
        "src/../.git/config",
        "vendor/library/.git/config",
        "shortcut/config",
        "settings",
        "src/.git/config",
        "new/.git",
        "new/.git/config",
        absolute.to_str().unwrap(),
    ] {
        place.assert_refused(&mut kernel, "Write", json!({"path": path, "content": "x"}));
    }
    let edit = json!({"path": ".git/config", "old": "original", "new": "x"});
    place.assert_refused(&mut kernel, "Edit", edit);
    assert!(!place.root.join(".git/hooks").exists());
    assert!(!place.root.join("data/config").exists());
    assert!(!place.root.join("new").exists());

    let read = place.call(&mut kernel, "Read", json!({"path": ".git/config"}));
    assert_eq!(read["result"]["content"], "original");
    for path in [
        ".gitignore",
        ".github/workflows/check.yml",
        "src/git/config",
    ] {
        let answer = place.call(&mut kernel, "Write", json!({"path": path, "content": "x"}));
        assert_eq!(answer["status"], "ok", "{path}: {answer}");
    }
    kernel.shutdown();
}

/// `"root": 5` used to mean no root at all.
#[test]
fn a_setting_that_cannot_be_read_stops_the_tool() {
    let mut place = Place::new();
    let root = place.root.clone();
    let made = root.join("made");
    for (wrong, config) in [
        ("root", json!({"root": 5})),
        ("rooot", json!({"root": root, "rooot": "/"})),
        ("Root", json!({"Root": root})),
        ("exclusive", json!({"root": root, "exclusive": "yes"})),
    ] {
        let mut kernel = place.configured(config.clone(), None);
        for (tool, arguments) in [
            ("Read", json!({"path": root.join("src/lib.rs")})),
            ("Write", json!({"path": made, "content": "x"})),
            (
                "Run",
                json!({"command": format!("touch '{}'", made.display())}),
            ),
            ("Find", json!({"glob": "*"})),
        ] {
            let answer = place.call(&mut kernel, tool, arguments);
            assert_eq!(
                answer["error"]["code"], "tool.misconfigured",
                "{tool} with {config}: {answer}"
            );
            let message = answer["error"]["message"].as_str().unwrap();
            assert!(message.contains(&format!("`{wrong}`")), "{message}");
        }
        kernel.shutdown();
        assert!(!made.exists(), "{config}");
    }
}

/// A path or nothing at all would match no name, and so protect nothing.
#[test]
fn a_read_only_name_has_to_be_a_name() {
    let mut place = Place::new();
    for name in [
        "",
        ".",
        "..",
        "/",
        ".git/",
        "/.git",
        "./.git",
        ".git/config",
    ] {
        let config = json!({"root": place.root, "readOnly": [name]});
        let mut kernel = place.configured(config, None);
        let write = json!({"path": "new", "content": "x"});
        let answer = place.call(&mut kernel, "Write", write);
        assert_eq!(answer["error"]["code"], "tool.misconfigured", "{name:?}");
        kernel.shutdown();
    }
    assert!(!place.root.join("new").exists());
}

/// The volume decides which names are the same. What it treats as one is tried
/// out here, because that differs from volume to volume.
#[test]
fn another_spelling_of_a_read_only_name_is_recognized_where_the_volume_does() {
    let mut place = Place::new();
    let kept = [".git", ".ssh", "caf\u{e9}"];
    let spellings = [
        (".git", ".GIT"),
        (".git", ".g\u{200c}it"),
        (".git", "\u{feff}.git"),
        (".ssh", ".\u{17f}\u{17f}h"),
        ("caf\u{e9}", "cafe\u{301}"),
    ];
    for name in kept {
        std::fs::create_dir(place.root.join(name)).unwrap();
        std::fs::write(place.root.join(name).join("config"), "original").unwrap();
    }
    let config = json!({"root": place.root, "readOnly": kept});
    let mut kernel = place.configured(config, None);
    for (name, spelling) in spellings {
        let path = format!("{spelling}/config");
        place.call(&mut kernel, "Write", json!({"path": path, "content": "x"}));
        let config = place.root.join(name).join("config");
        let now = std::fs::read_to_string(config).unwrap();
        assert_eq!(now, "original", "{name} as {spelling:?}");
    }
    kernel.shutdown();
}

/// Only what is below the directory counts, not where the directory lies.
#[test]
fn a_directory_inside_one_of_that_name_can_be_written() {
    let mut place = Place::new();
    let root = place.root.join(".git/worktrees/one");
    std::fs::create_dir_all(&root).unwrap();
    let config = json!({"root": root, "readOnly": [".git", "one"]});
    let mut kernel = place.configured(config, None);
    let write = |path: &str| json!({"path": path, "content": "x"});
    let answer = place.call(&mut kernel, "Write", write("file"));
    assert_eq!(answer["status"], "ok", "{answer}");
    place.assert_refused(&mut kernel, "Write", write(".git"));
    // Also one that is only another way to the directory itself
    std::os::unix::fs::symlink(&root, root.join(".git")).unwrap();
    place.assert_refused(&mut kernel, "Write", write(".git/file"));
    kernel.shutdown();
}

/// A directory whose name is no text is not mistaken for one that has the
/// replacement character in its place. macOS refuses such names.
#[cfg(target_os = "linux")]
#[test]
fn a_command_starts_in_the_very_directory_that_was_checked() {
    use std::os::unix::ffi::OsStrExt;
    let mut place = Place::new();
    let real = place.root.join(std::ffi::OsStr::from_bytes(b"d\xff"));
    std::fs::create_dir(&real).unwrap();
    place.link("link", &real);
    place.link("d\u{fffd}", &place.outside);
    let mut kernel = place.kernel();
    let run = json!({"command": "ls", "cwd": "link"});
    let ran = place.call(&mut kernel, "Run", run);
    kernel.shutdown();
    assert_eq!(ran["result"]["stdout"], "", "{ran}");
}
