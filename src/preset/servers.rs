//! The person's MCP servers in an assembly: a component for each, on the same
//! wires as the other tools, with rules that make every call a question.

use serde_json::{json, Value};

use crate::components::operation_policy::{Decision, ToolRule};
use crate::components::{mcp, mcp_server};
use crate::mcp::config::{Confirmed, ConfirmedTool, Entry, Files, Server, State};
use crate::{ComponentInstance, Wire};

use super::StandardAssembly;

/// All that are set up, with their tools kept out of the schema. A server that
/// cannot be used is left out, and the person is told why.
pub(super) fn add_all(
    parts: &mut StandardAssembly,
    files: &Files,
    entries: Vec<Entry>,
) -> Result<(), String> {
    let mut off = Vec::new();
    let mut rules = vec![ask_about_the_rest()];
    let mut deferred = Vec::new();
    if entries.is_empty() {
        return Ok(());
    }
    for entry in entries {
        let (server, confirmed) = match entry.state {
            State::Ready { server, confirmed } => (server, confirmed),
            State::Off(why) => {
                off.push(json!({"server": entry.name, "why": why}));
                continue;
            }
            State::Disabled => continue,
        };
        for tool in &confirmed.tools {
            let decision = match server.allows(&tool.name) {
                true => Decision::Allow,
                false => Decision::Prompt,
            };
            rules.push(rule(&entry.name, tool, decision));
            deferred.push(json!(tool.offered_as));
        }
        add(parts, files, &entry.name, &server, &confirmed);
    }
    add_shared(parts, off);
    extend(
        parts,
        "operations",
        "toolRules",
        rules.iter().map(|rule| json!(rule)),
    )?;
    extend(parts, "ctx", "deferTools", deferred.iter().cloned())?;
    extend(parts, "tool-catalog", "deferred", deferred.into_iter())
}

/// These tools and no other, offered outright and called without a question. It
/// takes both, the command line and the person's own `allow`: neither whoever
/// writes the one nor whoever writes the other can open a tool alone.
pub(super) fn add_some(
    parts: &mut StandardAssembly,
    files: &Files,
    entries: Vec<Entry>,
    wanted: &[String],
) -> Result<(), String> {
    let mut missing: Vec<&String> = wanted.iter().collect();
    let mut rules = vec![ToolRule {
        decision: Decision::Forbidden,
        ..ask_about_the_rest()
    }];
    for entry in entries {
        let of_this = |name: &&String| name.starts_with(&format!("mcp__{}__", entry.name));
        let why = match &entry.state {
            State::Ready { .. } => None,
            State::Off(why) => Some(why.as_str()),
            State::Disabled => Some("the server is disabled in mcp.json"),
        };
        if let (Some(why), Some(name)) = (why, missing.iter().find(|name| of_this(name))) {
            return Err(format!("{name} cannot be used: {why}"));
        }
        let State::Ready {
            server,
            mut confirmed,
        } = entry.state
        else {
            continue;
        };
        confirmed
            .tools
            .retain(|tool| wanted.contains(&tool.offered_as));
        if confirmed.tools.is_empty() {
            continue;
        }
        for tool in &confirmed.tools {
            if !server.allows(&tool.name) {
                return Err(format!(
                    "{} also has to be allowed where the server is set up: add {:?} to `allow` \
                     of {:?} in mcp.json",
                    tool.offered_as, tool.name, entry.name
                ));
            }
            missing.retain(|name| **name != tool.offered_as);
            rules.push(rule(&entry.name, tool, Decision::Allow));
        }
        add(parts, files, &entry.name, &server, &confirmed);
    }
    if let Some(name) = missing.first() {
        return Err(format!(
            "there is no confirmed MCP tool {name}. `lattice mcp list` shows the ones there are"
        ));
    }
    add_shared(parts, Vec::new());
    extend(
        parts,
        "operations",
        "toolRules",
        rules.iter().map(|rule| json!(rule)),
    )
}

/// Behind every other rule: a tool that none is written for asks.
fn ask_about_the_rest() -> ToolRule {
    ToolRule {
        tool: "mcp__*".into(),
        decision: Decision::Prompt,
        fingerprint: None,
        origin: None,
    }
}

fn rule(server: &str, tool: &ConfirmedTool, decision: Decision) -> ToolRule {
    let short = tool.offered_as.strip_prefix(&format!("mcp__{server}__"));
    ToolRule {
        tool: tool.offered_as.clone(),
        decision,
        fingerprint: Some(tool.fingerprint.clone()),
        // Under the name it is offered by, whose letters are all known
        origin: Some(json!({"server": server, "tool": short,
            "saidToBeReadOnly": tool.said_to_be_read_only})),
    }
}

fn add(
    (registry, factories, assembly): &mut StandardAssembly,
    files: &Files,
    server: &str,
    set_up: &Server,
    confirmed: &Confirmed,
) {
    let name = mcp_server::name(server);
    registry.insert(
        name.clone(),
        mcp_server::manifest(server, set_up, confirmed),
    );
    factories.insert(
        name.clone(),
        Box::new(|c| Box::new(mcp_server::McpServer::from_config(c))),
    );
    assembly.instances.insert(
        name.clone(),
        ComponentInstance {
            component: name.clone(),
            config: Some(mcp_server::config(server, files, set_up, confirmed)),
            requires: vec!["tool-provider".into()],
        },
    );
    for (from, to) in [
        ("trust.forward", format!("{name}.execute")),
        ("ui.interrupt", format!("{name}.control")),
    ] {
        assembly.wires.push(Wire::new(from, &to));
    }
    for (from, to) in [("outcome", "loop.tools"), ("interrupted", "loop.faults")] {
        assembly
            .wires
            .push(Wire::new(&format!("{name}.{from}"), to));
    }
}

fn add_shared((registry, factories, assembly): &mut StandardAssembly, off: Vec<Value>) {
    registry.insert(mcp::NAME.into(), mcp::manifest());
    factories.insert(
        mcp::NAME.into(),
        Box::new(|c| Box::new(mcp::Mcp::from_config(c))),
    );
    assembly.instances.insert(
        mcp::NAME.into(),
        ComponentInstance::new(mcp::NAME, Some(json!({ "off": off }))),
    );
}

/// Add to a list in the configuration of an instance.
fn extend(
    (_, _, assembly): &mut StandardAssembly,
    instance: &str,
    key: &str,
    more: impl Iterator<Item = Value>,
) -> Result<(), String> {
    let config = assembly
        .instances
        .get_mut(instance)
        .map(|instance| instance.config.get_or_insert_with(|| json!({})));
    let list = config.map(|config| {
        if config[key].is_null() {
            config[key] = json!([]);
        }
        &mut config[key]
    });
    match list.and_then(Value::as_array_mut) {
        Some(list) => list.extend(more),
        None => return Err(format!("the assembly has no list `{key}` in `{instance}`")),
    }
    Ok(())
}

#[cfg(test)]
mod tests;
