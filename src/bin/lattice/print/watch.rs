//! What the ledger says about a run while it goes on: which message is ours,
//! what was refused, what it cost, and whether it can still end by itself.

use std::collections::{HashMap, HashSet};

use lattice::components::skill_library::asking;
use lattice::components::{browser_tools, expert_definitions, operation_policy, trust_policy};
use lattice::usage::Counts;
use lattice::{core_events as ce, preset, EventEnvelope, LogReader};
use serde_json::{json, Map, Value};

use super::pipes::one_line;

/// Without one of these a message does not reach the loop, or a tool call does
/// not reach its tool. Of the loop itself the driver knows, and a call without
/// a model or a context gate ends the turn.
const ON_THE_WAY: &[&str] = &["skills", "expert-review", "operations", "trust"];

/// Long enough to recognize a command or a path by.
const SUMMARY: usize = 200;
/// The model may call a tool by any name it likes.
const NAME: usize = 60;

#[derive(Default)]
pub(super) struct Watch {
    /// The event that holds the task, once it is recorded
    pub task: Option<String>,
    pub denied: Vec<Value>,
    pub model: Option<String>,
    /// Rounds of tool calls since the task
    pub rounds: usize,
    /// The tools there are. A call to one of them that nobody takes was not
    /// refused; its component is gone.
    offered: HashSet<String>,
    /// What the model's profile calls the usage numbers
    usage_fields: Map<String, Value>,
    usage: [Option<u64>; 3],
    /// What each tool call asked for
    calls: HashMap<String, (String, String)>,
}

impl Watch {
    pub fn new(usage_fields: Map<String, Value>, offered: HashSet<String>) -> Self {
        Self {
            usage_fields,
            offered,
            ..Self::default()
        }
    }

    /// Take note of an event. `Some` says why the turn cannot end by itself.
    pub fn observe(&mut self, event: &EventEnvelope) -> Option<String> {
        let payload = &event.payload;
        match event.event_type.as_str() {
            ce::USER_MESSAGE if event.source == "ui" && event.causes.is_empty() => {
                self.task.get_or_insert_with(|| event.id.clone());
            }
            ce::MODEL_CALL_STARTED if payload.get("purpose").is_none() => {
                if let Some(model) = payload["model"].as_str() {
                    self.model = Some(model.to_string());
                }
            }
            ce::MODEL_CALL_COMPLETED => {
                self.count(&payload["usage"]);
                let calls = payload["toolCalls"].as_array();
                if self.task.is_some()
                    && event.source == preset::MAIN_MODEL
                    && calls.is_some_and(|calls| !calls.is_empty())
                {
                    self.rounds += 1;
                }
            }
            ce::TOOL_EXEC_STARTED => {
                let call = payload["call"].as_str().unwrap_or_default().to_string();
                let tool = payload["tool"].as_str().unwrap_or_default().to_string();
                self.calls
                    .entry(call)
                    .or_insert_with(|| (tool, summary(&payload["arguments"])));
            }
            ce::TOOL_EXEC_COMPLETED => {
                let kind = match payload["error"]["code"].as_str() {
                    Some("operation.denied" | "trust.not_granted") => "not_allowed",
                    Some("tool.path_refused") => "path_refused",
                    Some("tool.address_refused") => "address_refused",
                    _ => return None,
                };
                self.deny(kind, &payload["call"]);
            }
            ce::INTERRUPTED if payload["by"] == "no_provider" => {
                // A call of the dispatcher ends like this if it does not say what
                // to run. No tool is missing then.
                let tool = payload["tool"].as_str();
                let tool = tool.filter(|tool| *tool != lattice::DEFERRED_DISPATCHER);
                if tool.is_some_and(|tool| !self.offered.contains(tool)) {
                    self.deny("not_offered", &payload["call"]);
                }
            }
            _ => return self.stuck(event),
        }
        None
    }

    fn stuck(&self, event: &EventEnvelope) -> Option<String> {
        let payload = &event.payload;
        let gone = |component: &Value, problem: &Value| {
            let component = component.as_str()?;
            ON_THE_WAY.contains(&component).then(|| {
                let problem = problem.as_str().unwrap_or("it crashed");
                format!("the component `{component}` failed: {problem}")
            })
        };
        match event.event_type.as_str() {
            ce::COMPONENT_CRASHED => gone(&payload["component"], &payload["detail"]),
            ce::ERROR => match payload["code"].as_str()? {
                "core.component_failed" => {
                    gone(&payload["detail"]["component"], &payload["message"])
                }
                code @ "core.dispatch_budget_exceeded" => Some(format!(
                    "{code}: {}",
                    payload["message"].as_str().unwrap_or_default()
                )),
                // The task itself was not accepted
                code if self.task.is_none() && payload["detail"]["source"] == "ui" => {
                    Some(format!(
                        "{code}: {}",
                        payload["message"].as_str().unwrap_or_default()
                    ))
                }
                _ => None,
            },
            // Nothing in this assembly asks. If something did, the turn would
            // wait for a person forever.
            operation_policy::AUTH_REQUESTED
            | trust_policy::AUTH_REQUESTED
            | browser_tools::AUTH_REQUESTED
            | expert_definitions::AUTH_REQUESTED
            | asking::AUTH_REQUESTED => Some(format!(
                "`{}` asks for permission, and nobody can answer",
                event.source
            )),
            _ => None,
        }
    }

    fn deny(&mut self, kind: &str, call: &Value) {
        let known = call.as_str().and_then(|call| self.calls.get(call));
        let (tool, summary) = known.cloned().unwrap_or_default();
        self.denied
            .push(json!({"tool": one_line(&tool, NAME), "kind": kind, "summary": summary}));
    }

    fn count(&mut self, report: &Value) {
        let counts = Counts::read(report, &self.usage_fields);
        let input = counts.whole_input().map(|input| input.tokens);
        for (sum, count) in self
            .usage
            .iter_mut()
            .zip([input, counts.cached, counts.output])
        {
            if let Some(count) = count {
                *sum = Some(sum.unwrap_or(0).saturating_add(count));
            }
        }
    }

    /// `input` is all of it, `cacheRead` the part that came from the cache.
    /// `null` = no provider reported it.
    pub fn usage(&self) -> Value {
        let [input, cached, output] = self.usage;
        json!({"input": input, "cacheRead": cached, "output": output})
    }
}

/// What a call was about, on one line.
fn summary(arguments: &Value) -> String {
    let about = ["command", "path", "url", "query", "pattern", "glob", "name"]
        .iter()
        .find_map(|key| arguments[key].as_str())
        .unwrap_or_default();
    one_line(about, SUMMARY)
}

/// Whether `event` came about through `task`, followed back over the causes.
pub(super) fn follows(
    reader: &LogReader,
    event: &EventEnvelope,
    task: &str,
) -> std::io::Result<bool> {
    let Some(first) = reader.header(task)?.map(|header| header.seq) else {
        return Ok(false);
    };
    let mut ahead = event.causes.clone();
    let mut seen = HashSet::new();
    while let Some(id) = ahead.pop() {
        if id == task {
            return Ok(true);
        }
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Some(cause) = reader.get(&id)?.filter(|cause| cause.seq > first) {
            ahead.extend(cause.causes.iter().cloned());
        }
    }
    Ok(false)
}

#[cfg(test)]
#[path = "watch/tests.rs"]
mod tests;
