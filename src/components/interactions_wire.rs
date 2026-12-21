//! Pure Google Interactions API wire encoding. Requests are stateless
//! (`store: false`): the ledger, not the provider, holds the conversation.
//! Provider-owned steps, thought signatures included, are never translated;
//! they go back exactly as they arrived.
use serde_json::{json, Value};

/// The documented `thinking_level` values, weakest first. Used only when the
/// model's profile declares no rungs of its own.
pub const THINKING_LEVELS: [&str; 5] = ["minimal", "low", "medium", "high", "xhigh"];

/// Convert neutral materialized messages into Interactions input steps.
pub fn input_steps(messages: &[Value]) -> Result<Vec<Value>, String> {
    let mut steps = Vec::new();
    // Function results name their function; the call that asked for it came
    // earlier in the same material.
    let mut names = std::collections::HashMap::new();
    for message in messages {
        if message.get("_native_compaction").is_some() {
            return Err("native Responses compaction requires its originating dialect".into());
        }
        if let Some(native) = message["_interactions_steps"].as_array() {
            for step in native {
                if step["type"] == "function_call" {
                    if let (Some(id), Some(name)) = (step["id"].as_str(), step["name"].as_str()) {
                        names.insert(id.to_owned(), name.to_owned());
                    }
                }
            }
            steps.extend(native.iter().cloned());
            continue;
        }
        match message["role"].as_str() {
            Some("tool") => {
                let id = message["tool_call_id"]
                    .as_str()
                    .ok_or("tool result has no call id")?;
                let text = match &message["content"] {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                let mut step = json!({"type":"function_result", "call_id": id,
                    "result": [{"type":"text","text":text}]});
                if let Some(name) = names.get(id) {
                    step["name"] = json!(name);
                }
                steps.push(step);
            }
            Some("user") => {
                let content = user_content(&message["content"])?;
                if !content.is_empty() {
                    steps.push(json!({"type":"user_input","content":content}));
                }
            }
            Some("assistant") => {
                // Reasoning from another dialect has no Google signature and
                // cannot be replayed; only this dialect's own thoughts return.
                for part in message["_reasoning"].as_array().into_iter().flatten() {
                    if let Some(original) = part["opaque"].get("interactions") {
                        steps.push(original.clone());
                    }
                }
                if let Some(text) = message["content"].as_str().filter(|t| !t.is_empty()) {
                    steps.push(
                        json!({"type":"model_output","content":[{"type":"text","text":text}]}),
                    );
                }
                for call in message["tool_calls"].as_array().into_iter().flatten() {
                    let id = call["id"].as_str().ok_or("tool call has no id")?;
                    let name = call["function"]["name"]
                        .as_str()
                        .ok_or("tool call has no name")?;
                    let arguments: Value = serde_json::from_str(
                        call["function"]["arguments"].as_str().unwrap_or("{}"),
                    )
                    .map_err(|_| "historical tool arguments are not JSON")?;
                    names.insert(id.to_owned(), name.to_owned());
                    steps.push(
                        json!({"type":"function_call","id":id,"name":name,"arguments":arguments}),
                    );
                }
            }
            _ => return Err("unsupported Interactions message role".into()),
        }
    }
    Ok(steps)
}

fn user_content(content: &Value) -> Result<Vec<Value>, String> {
    let mut parts = Vec::new();
    match content {
        Value::String(text) if !text.is_empty() => {
            parts.push(json!({"type":"text","text":text}));
        }
        Value::String(_) | Value::Null => {}
        Value::Array(items) => {
            for part in items {
                match part["type"].as_str() {
                    Some("text") => parts.push(json!({"type":"text","text":part["text"]})),
                    Some("image_url") => {
                        let url = part["image_url"]["url"].as_str().unwrap_or_default();
                        let (mime_type, data) = url
                            .strip_prefix("data:")
                            .and_then(|rest| rest.split_once(";base64,"))
                            .ok_or("Interactions images must be inline base64 data")?;
                        parts.push(json!({"type":"image","mime_type":mime_type,"data":data}));
                    }
                    _ => return Err("unsupported Interactions content part".into()),
                }
            }
        }
        _ => return Err("unsupported Interactions user content".into()),
    }
    Ok(parts)
}

pub fn request(model: &str, input: Vec<Value>, tools: &[Value], max_tokens: u64) -> Value {
    let tools: Vec<Value> = tools
        .iter()
        .map(|tool| {
            json!({"type": "function", "name": tool["name"],
                "description": tool["description"], "parameters": tool["parameters"]})
        })
        .collect();
    let mut body = json!({"model": model, "input": input, "stream": true, "store": false,
        "generation_config": {"max_output_tokens": max_tokens, "thinking_summaries": "auto"}});
    if !tools.is_empty() {
        body["tools"] = json!(tools);
    }
    body
}

/// Folds `step.start` / `step.delta` / `step.stop` events into whole steps.
/// The terminal `interaction.completed` event carries status and usage but,
/// per the streaming documentation, not the steps themselves.
#[derive(Debug, Default)]
pub struct StepAssembler {
    steps: Vec<Option<Value>>,
    arguments: Vec<Option<String>>,
    stopped: Vec<bool>,
}

impl StepAssembler {
    fn slot(&mut self, index: usize) -> Result<(), String> {
        // A sparse index from a malformed stream must not allocate unbounded memory.
        if index > self.steps.len() + 1024 {
            return Err("step index out of range".into());
        }
        if self.steps.len() <= index {
            self.steps.resize(index + 1, None);
            self.arguments.resize(index + 1, None);
            self.stopped.resize(index + 1, false);
        }
        Ok(())
    }

    /// Feed one SSE payload. Returns display text for a text delta.
    pub fn push(&mut self, event: &Value) -> Result<Option<String>, String> {
        let index = || {
            event["index"]
                .as_u64()
                .map(|i| i as usize)
                .ok_or_else(|| "step event has no index".to_string())
        };
        match event["event_type"].as_str() {
            Some("step.start") => {
                let index = index()?;
                self.slot(index)?;
                if !event["step"].is_object() {
                    return Err("step.start carries no step".into());
                }
                // A reused index would let a stale stop vouch for a new call.
                if self.steps[index].is_some() {
                    return Err("step index started twice".into());
                }
                self.steps[index] = Some(event["step"].clone());
                Ok(None)
            }
            Some("step.delta") => {
                let index = index()?;
                self.slot(index)?;
                if self.stopped[index] {
                    return Err("step.delta after its step.stop".into());
                }
                let step = self.steps[index]
                    .as_mut()
                    .ok_or("step.delta before its step.start")?;
                let delta = &event["delta"];
                match delta["type"].as_str() {
                    Some("text") => {
                        let text = delta["text"].as_str().unwrap_or_default();
                        append_text(step, "content", text);
                        Ok(Some(text.to_owned()))
                    }
                    Some("thought_summary") => {
                        let text = delta["content"]["text"].as_str().unwrap_or_default();
                        append_text(step, "summary", text);
                        Ok(None)
                    }
                    Some("thought_signature") => {
                        step["signature"] = delta["signature"].clone();
                        Ok(None)
                    }
                    Some("arguments_delta") => {
                        let piece = delta["arguments"].as_str().unwrap_or_default();
                        self.arguments[index]
                            .get_or_insert_with(String::new)
                            .push_str(piece);
                        Ok(None)
                    }
                    // Other deltas (images, audio) belong to output kinds this
                    // adapter never requests; `completed` rejects such steps.
                    _ => Ok(None),
                }
            }
            Some("step.stop") => {
                let index = index()?;
                self.slot(index)?;
                if self.stopped[index] {
                    return Err("step stopped twice".into());
                }
                let step = self.steps[index]
                    .as_mut()
                    .ok_or("step.stop before its step.start")?;
                if let Some(raw) = self.arguments[index].take() {
                    // Streamed arguments replace the empty placeholder from
                    // step.start. A fragment that does not parse is kept as a
                    // string, which `completed` refuses to execute.
                    step["arguments"] = serde_json::from_str(&raw).unwrap_or(Value::String(raw));
                }
                self.stopped[index] = true;
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    /// Steps in index order. A step that never stopped is unfinished; only a
    /// function call makes that fatal, because it would otherwise execute.
    pub fn finish(self) -> Result<Vec<Value>, String> {
        let mut steps = Vec::new();
        for (index, step) in self.steps.into_iter().enumerate() {
            let Some(step) = step else { continue };
            if step["type"] == "function_call" && !self.stopped[index] {
                return Err("tool call is not complete".into());
            }
            steps.push(step);
        }
        Ok(steps)
    }
}

fn append_text(step: &mut Value, field: &str, text: &str) {
    if !step[field].is_array() {
        step[field] = json!([]);
    }
    let items = step[field].as_array_mut().expect("array just ensured");
    match items.last_mut() {
        Some(last) if last["type"] == "text" => {
            let joined = format!("{}{text}", last["text"].as_str().unwrap_or_default());
            last["text"] = json!(joined);
        }
        _ => items.push(json!({"type":"text","text":text})),
    }
}

fn texts(items: &Value) -> Result<String, String> {
    let mut text = String::new();
    for item in items.as_array().into_iter().flatten() {
        match item["type"].as_str() {
            Some("text") => text.push_str(item["text"].as_str().ok_or("text is missing")?),
            _ => return Err("unsupported Interactions output content".into()),
        }
    }
    Ok(text)
}

/// Only a terminal interaction becomes a ledger result. Deltas are display
/// notifications, never a second source for tool arguments.
pub fn completed(status: &str, steps: &[Value], usage: Option<&Value>) -> Result<Value, String> {
    if !matches!(status, "completed" | "requires_action" | "incomplete") {
        return Err(format!("interaction ended with status {status:?}"));
    }
    let mut text = String::new();
    let mut calls = Vec::new();
    let mut reasoning = Vec::new();
    for step in steps {
        match step["type"].as_str() {
            Some("model_output") => text.push_str(&texts(&step["content"])?),
            Some("thought") => {
                let summary = texts(&step["summary"]).unwrap_or_default();
                let mut part = if summary.is_empty() {
                    json!({"kind":"hidden"})
                } else {
                    json!({"kind":"text","text":summary})
                };
                part["opaque"] = json!({"interactions": step});
                reasoning.push(part);
            }
            Some("function_call") => {
                // A truncated interaction cannot vouch for any of its calls.
                if status == "incomplete" {
                    return Err("tool call is not complete".into());
                }
                let arguments = &step["arguments"];
                if arguments.is_string() {
                    return Err("invalid tool arguments JSON".into());
                }
                if !arguments.is_object() {
                    return Err("tool arguments must be an object".into());
                }
                calls.push(json!({
                    "id": step["id"].as_str().filter(|id| !id.is_empty()).ok_or("missing call id")?,
                    "tool": step["name"].as_str().ok_or("missing function name")?,
                    "arguments": arguments,
                }));
            }
            _ => return Err("unsupported Interactions step".into()),
        }
    }
    let stop = if status == "incomplete" {
        "length"
    } else if calls.is_empty() {
        "stop"
    } else {
        "tool_calls"
    };
    let mut result = json!({"status":"ok", "text":text, "stopReason":stop,
        "toolCalls":calls, "reasoning":reasoning, "interactionsSteps":steps});
    if let Some(usage) = usage.filter(|usage| usage.is_object()) {
        result["usage"] = usage.clone();
    }
    Ok(result)
}

#[cfg(test)]
#[path = "interactions_wire_tests.rs"]
mod tests;
