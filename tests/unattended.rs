//! The assembly of `lattice -p`: what the model is offered for each permission,
//! what it is told, and that nothing around the gates is left.

#[path = "common/own_home.rs"]
mod own_home;

use std::collections::BTreeSet;

use lattice::preset::{self, Commands, PresetConfig, Unattended};
use lattice::{Kernel, KernelOptions};
use serde_json::{json, Value};

const ALWAYS: &[&str] = &["Read", "Ls", "Find", "Grep", "LoadSkill"];

fn config() -> PresetConfig {
    std::env::set_var("LATTICE_SCRIPTED", "1");
    PresetConfig::from_env()
}

#[test]
fn each_permission_brings_its_tools_and_no_other() {
    if own_home::ran_in_own_home() {
        return;
    }
    // Away from this repository, whose rules would be told as well
    std::env::set_current_dir(std::env::var_os("HOME").unwrap()).unwrap();
    let cfg = config();
    let some = || Commands::StartingWith(vec![vec!["cargo".into(), "test".into()]]);
    for commands in [Commands::None, some(), Commands::Any] {
        for bits in 0..8 {
            let run = Unattended {
                write: bits & 1 != 0,
                network: bits & 2 != 0,
                ignore_project: bits & 4 != 0,
                commands: commands.clone(),
                tools: vec![],
                max_tool_rounds: None,
            };
            let mut expected: BTreeSet<&str> = ALWAYS.iter().copied().collect();
            if run.write {
                expected.extend(["Write", "Edit"]);
            }
            if run.network {
                expected.extend(["Fetch", "WebSearch"]);
            }
            if run.commands != Commands::None {
                expected.insert("Run");
            }
            if run.ignore_project {
                expected.remove("LoadSkill");
            }
            let (registry, mut factories, assembly) =
                preset::unattended_assembly(&cfg, "/", &run).unwrap();
            let gate = assembly.instances["operations"].config.as_ref().unwrap();
            assert_eq!(gate["stance"], "deny");
            assert_eq!(gate["rulesOnly"], true);
            let trust = assembly.instances["trust"].config.as_ref().unwrap();
            assert_eq!(trust["stance"], "deny");
            let options = KernelOptions::default();
            let kernel = Kernel::start(&assembly, &registry, &mut factories, options).unwrap();
            let tools = kernel.tool_decls();
            let offered: BTreeSet<&str> = tools
                .iter()
                .filter_map(|tool| tool["name"].as_str())
                .collect();
            assert_eq!(offered, expected, "{run:?}");
            for tool in &tools {
                let text = tool.to_string();
                assert!(!text.contains("background\":"), "{text}");
            }
            let told: String = kernel
                .prompt_fragments()
                .into_iter()
                .map(|(_, text)| text)
                .collect();
            for unheard in ["background=true", "approve", "woken"] {
                assert!(!told.contains(unheard), "{unheard}: {told}");
            }
            kernel.shutdown();
        }
    }
}

/// A custom assembly and installed components are not cut down, they are left
/// out: a wire in them could lead around a gate.
#[test]
fn every_tool_request_passes_both_gates() {
    if own_home::ran_in_own_home() {
        return;
    }
    let mut cfg = config();
    cfg.overlay = Some("/nonexistent/overlay.json".into());
    cfg.assembly = Some("/nonexistent/assembly.json".into());
    let run = Unattended {
        write: true,
        network: true,
        commands: Commands::Any,
        ..Default::default()
    };
    let (_, _, assembly) = preset::unattended_assembly(&cfg, "/", &run).unwrap();
    for wire in &assembly.wires {
        if wire.to.ends_with(".execute") {
            assert_eq!(wire.from, "trust.forward", "{wire:?}");
        }
    }
    let to = |port: &str| {
        let from = assembly.wires.iter().filter(|wire| wire.to == port);
        from.map(|wire| wire.from.as_str()).collect::<Vec<_>>()
    };
    assert_eq!(to("trust.review"), ["operations.forward"]);
    assert_eq!(to("operations.review"), ["expert-review.forward"]);
    assert_eq!(to("expert-review.review"), ["loop.run"]);
}

/// A provider's own tools run on its side, behind no gate here.
#[test]
fn the_provider_s_own_tools_follow_the_permission_too() {
    if own_home::ran_in_own_home() {
        return;
    }
    let mut cfg = config();
    cfg.adapter = "responses".into();
    cfg.model = "exam".into();
    cfg.base_url = "https://example.invalid".into();
    cfg.profile = Some(json!({"contextWindow": 100_000, "nativeWebSearch": true,
        "nativeImageGeneration": true, "systemPromptSupplement": "Of the model."}));
    for network in [false, true] {
        let run = Unattended {
            network,
            ..Default::default()
        };
        let (_, _, assembly) = preset::unattended_assembly(&cfg, "/", &run).unwrap();
        let model = assembly.instances[preset::MAIN_MODEL].config.as_ref();
        let on = |key: &str| model.unwrap().get(key) == Some(&Value::Bool(true));
        assert_eq!(on("nativeWebSearch"), network);
        assert!(!on("nativeImageGeneration"));
        let gate = assembly.instances["ctx"].config.as_ref().unwrap();
        let told = gate["profile"]["systemPromptSupplement"].as_str().unwrap();
        assert!(told.starts_with("Of the model.\n\n# This run"), "{told}");
        assert_eq!(told.contains("no access to the web"), !network);
    }
}
