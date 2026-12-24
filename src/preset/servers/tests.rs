use std::collections::BTreeSet;
use std::time::Duration;

use super::*;
use crate::components::operation_policy::Decision;
use crate::mcp::config::Launch;
use crate::mcp::Era;
use crate::preset::{standard_at_depth, unattended_assembly, PresetConfig, Unattended};
use crate::{Kernel, KernelOptions};

fn cfg() -> PresetConfig {
    PresetConfig {
        adapter: "scripted".into(),
        model: "scripted".into(),
        entry_id: None,
        base_url: String::new(),
        key_env: String::new(),
        profile: None,
        catalog_problems: vec![],
        workspace: None,
        context_window: 64_000,
        usage_input_field: "input_tokens".into(),
        system: "test".into(),
        thinking: None,
        scripted: Some(json!({"script": []})),
        overlay: None,
        assembly: None,
        mcp: None,
    }
}

fn files() -> Files {
    Files("/nonexistent".into())
}

/// A server with these tools. The first two letters of a tool say whether the
/// server calls it read-only.
fn ready(name: &str, tools: &[&str], allow: &[&str]) -> Entry {
    let tools = tools.iter().map(|tool| {
        let offered_as = format!("mcp__{name}__{tool}");
        ConfirmedTool {
            name: tool.to_string(),
            declaration: json!({"name": offered_as, "description": "",
                "parameters": {"type": "object"}, "effects": {"executes": true}}),
            offered_as,
            said_to_be_read_only: tool.starts_with("get"),
            fingerprint: format!("{name} {tool}"),
        }
    });
    let confirmed = Confirmed {
        era: Era::Greeting,
        tools: tools.collect(),
    };
    let server = Server {
        reach: Launch::default().into(),
        allow: allow.iter().map(|tool| tool.to_string()).collect(),
        timeout: Duration::from_secs(120),
    };
    Entry {
        name: name.into(),
        state: State::Ready { server, confirmed },
    }
}

fn off(name: &str) -> Entry {
    Entry {
        name: name.into(),
        state: State::Off("not confirmed".into()),
    }
}

fn started((registry, mut factories, assembly): StandardAssembly) -> Kernel {
    let options = KernelOptions::default();
    Kernel::start(&assembly, &registry, &mut factories, options).unwrap()
}

fn rules(parts: &StandardAssembly) -> Vec<ToolRule> {
    let config = parts.2.instances["operations"].config.as_ref().unwrap();
    serde_json::from_value(config["toolRules"].clone()).unwrap()
}

#[test]
fn servers_come_with_their_tools_out_of_the_schema_and_a_rule_for_each() {
    if crate::own_home::ran_in_own_home() {
        return;
    }
    let mut parts = standard_at_depth(&cfg(), 0).unwrap();
    let before = parts.2.instances.len();
    let entries = vec![
        ready("db", &["get_rows", "drop"], &["get_*"]),
        ready("mail", &["send"], &[]),
        off("old"),
    ];
    add_all(&mut parts, &files(), entries).unwrap();
    assert_eq!(parts.2.instances.len(), before + 3, "two servers and `mcp`");
    let names = ["mcp__db__get_rows", "mcp__db__drop", "mcp__mail__send"];
    for (instance, key) in [("ctx", "deferTools"), ("tool-catalog", "deferred")] {
        let list = &parts.2.instances[instance].config.as_ref().unwrap()[key];
        let list: Vec<&str> = list
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|n| n.as_str())
            .collect();
        assert!(
            names.iter().all(|name| list.contains(name)),
            "{instance}: {list:?}"
        );
        assert!(list.contains(&"Browser"), "and what was there before");
    }
    let rules = rules(&parts);
    let decision = |tool: &str| ToolRule::find(&rules, tool).map(|rule| rule.decision);
    assert_eq!(decision("mcp__db__get_rows"), Some(Decision::Allow));
    assert_eq!(decision("mcp__db__drop"), Some(Decision::Prompt));
    assert_eq!(decision("mcp__db__unknown"), Some(Decision::Prompt));
    assert_eq!(decision("Read"), None);
    let origin = ToolRule::find(&rules, "mcp__db__get_rows")
        .unwrap()
        .origin
        .clone();
    let expected = json!({"server": "db", "tool": "get_rows", "saidToBeReadOnly": true});
    assert_eq!(origin, Some(expected));
    // Whatever single rule is lost, a tool still asks or does not run
    for lost in 0..rules.len() {
        let mut left = rules.clone();
        left.remove(lost);
        for tool in names {
            let decision = ToolRule::find(&left, tool).map(|rule| rule.decision);
            assert!(decision.is_some(), "{tool} without rule {lost}");
            assert!(
                decision != Some(Decision::Allow) || tool == names[0],
                "{tool}"
            );
        }
    }

    // Two servers in one kernel, which an event type registered twice prevents
    let mut kernel = started(parts);
    kernel.run_until_quiescent().unwrap();
    let offered = kernel.tool_decls();
    let offered: BTreeSet<&str> = offered.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.iter().all(|name| offered.contains(name)));
    let told = kernel.prompt_fragments();
    let told: Vec<_> = told
        .iter()
        .filter(|(_, text)| text.contains("third parties"))
        .collect();
    assert_eq!(told.len(), 1, "said once: {told:?}");
    let events = kernel.log().replay(1).unwrap();
    let states: Vec<_> = events
        .iter()
        .filter(|e| e.event_type == mcp::STATE)
        .collect();
    assert_eq!(states.len(), 1, "{states:?}");
    assert_eq!(states[0].payload["server"], "old");
    assert_eq!(states[0].payload["state"], "off");
}

#[test]
fn no_way_to_a_server_leads_around_the_gates() {
    if crate::own_home::ran_in_own_home() {
        return;
    }
    let mut parts = standard_at_depth(&cfg(), 0).unwrap();
    add_all(&mut parts, &files(), vec![ready("db", &["drop"], &[])]).unwrap();
    let to: Vec<_> = parts
        .2
        .wires
        .iter()
        .filter(|w| w.to == "mcp-db.execute")
        .collect();
    assert_eq!(to.len(), 1);
    assert_eq!(to[0].from, "trust.forward");
    let wired = |from: &str, to: &str| parts.2.wires.iter().any(|w| w.from == from && w.to == to);
    assert!(wired("mcp-db.outcome", "loop.tools"));
    assert!(wired("mcp-db.interrupted", "loop.faults"));
    assert!(wired("ui.interrupt", "mcp-db.control"));
}

#[test]
fn without_servers_nothing_is_added() {
    if crate::own_home::ran_in_own_home() {
        return;
    }
    let mut parts = standard_at_depth(&cfg(), 0).unwrap();
    let before = json!(parts.2);
    add_all(&mut parts, &files(), vec![]).unwrap();
    assert_eq!(json!(parts.2), before);
}

fn some(entries: Vec<Entry>, wanted: &[&str]) -> Result<StandardAssembly, String> {
    let mut parts = unattended_assembly(&cfg(), "/", &Unattended::default())?;
    let wanted: Vec<String> = wanted.iter().map(|name| name.to_string()).collect();
    add_some(&mut parts, &files(), entries, &wanted)?;
    Ok(parts)
}

#[test]
fn a_run_without_a_person_gets_the_tools_named_and_no_other() {
    if crate::own_home::ran_in_own_home() {
        return;
    }
    let entries = || {
        vec![
            ready("db", &["get_rows", "drop"], &["get_rows", "drop"]),
            ready("mail", &["send"], &["*"]),
        ]
    };
    let parts = some(entries(), &["mcp__db__get_rows"]).unwrap();
    assert!(!parts.2.instances.contains_key("mcp-mail"));
    let rules = rules(&parts);
    let decision = |tool: &str| ToolRule::find(&rules, tool).unwrap().decision;
    assert_eq!(decision("mcp__db__get_rows"), Decision::Allow);
    for other in ["mcp__db__drop", "mcp__mail__send", "mcp__db__get_rows2"] {
        assert_eq!(decision(other), Decision::Forbidden, "{other}");
    }
    // Outright, because nothing there finds deferred ones
    let deferred = &parts.2.instances["ctx"].config.as_ref().unwrap()["deferTools"];
    assert_eq!(deferred, &json!([]));
    let kernel = started(parts);
    let offered = kernel.tool_decls();
    let servers = offered.iter().filter_map(|t| t["name"].as_str());
    let servers: Vec<_> = servers.filter(|name| name.starts_with("mcp__")).collect();
    assert_eq!(servers, ["mcp__db__get_rows"]);
}

#[test]
fn a_tool_that_only_one_side_allows_stops_the_run() {
    if crate::own_home::ran_in_own_home() {
        return;
    }
    let problem = |entries, wanted: &[&str]| some(entries, wanted).err().unwrap();
    let db = || ready("db", &["get_rows", "drop"], &["get_*"]);
    let refused = problem(vec![db()], &["mcp__db__drop"]);
    assert!(refused.contains("`allow` of \"db\""), "{refused}");
    let unknown = problem(vec![db()], &["mcp__db__get_rows", "mcp__db__other"]);
    assert!(
        unknown.contains("no confirmed MCP tool mcp__db__other"),
        "{unknown}"
    );
    let unusable = problem(vec![off("old"), db()], &["mcp__old__x"]);
    assert!(unusable.contains("not confirmed"), "{unusable}");
    // One that nobody asked for may be off
    assert!(some(vec![off("old"), db()], &["mcp__db__get_rows"]).is_ok());
}
