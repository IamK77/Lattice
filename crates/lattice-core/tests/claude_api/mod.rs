//! The Messages API of Claude, played locally from its documentation.
//!
//! It signs every thinking block over the system prompt, tools and messages
//! before it, and refuses a request that sends a block back after any of those
//! changed
//! (<https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks>).
//! It takes no thinking block without a signature and no request that ends with
//! an assistant message, and thinking takes its share of the output limit. Which models can turn thinking off, and what the others
//! answer, is in
//! <https://platform.claude.com/docs/en/build-with-claude/thinking/turn-off/troubleshooting>.
//!
//! It is not evidence of what the real endpoint does beyond what is written
//! there. Two test files use it, and each only a part.
#![allow(dead_code)]

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const BETA: &str = "thinking-binding-controls-2026-08-01";
pub const BOUND: &str = "Invalid `signature` in `thinking` block. The block is bound to a different conversation. Remove the block, or set `thinking.block_binding.prefix_mismatch_behavior` to \"drop_block\".";
const ALWAYS_THINKS: &str = "\"thinking.type.disabled\" is not supported for this model. Use \"thinking.type.adaptive\" and to minimize thinking, set \"output_config.effort\" to \"low\".";
const BETWEEN_TOOLS: &str = "To turn thinking off on this model, send \"thinking\": {\"type\": \"between_tools\"} instead of {\"type\": \"disabled\"}. The model does not think before responding. The short updates it writes between tool calls come back as thinking blocks.";
const PREFILL: &str = "This model does not support assistant message prefill. The conversation must end with a user message.";
/// What a reply spends on thinking, out of its output limit.
const THOUGHT: u64 = 1024;
pub const SUMMARY: &str = "Done: looked twice\nState: idle\nOpen: none\nFacts: none";

#[derive(Clone, Copy, PartialEq)]
pub enum Endpoint {
    /// The API itself, or a gateway that forwards everything, with a model
    /// that can turn thinking off: Claude Haiku 5.5.
    Direct,
    /// The same with a model that always thinks, such as Claude Opus 5.6.
    AlwaysThinks,
    /// The same with Claude Sonnet 5.5, which has another word for `disabled`.
    BetweenTools,
    /// A gateway to such a model that does not take an effort either.
    RefusesEffort,
    /// Not Claude: takes `disabled`, checks no signature, and needs a thinking
    /// block in front of every tool call, as DeepSeek did when it was measured
    /// on 2026-07-31. It signs nothing, like some compatible services.
    NeedsThinking,
    /// A gateway that forwards the body but not the beta header.
    LosesHeader,
    /// A gateway that forwards neither the header nor the setting.
    LosesSetting,
    /// A gateway that refuses a field it does not know, in its own words.
    RefusesSetting(u16),
    /// Answers every request with this 400.
    Always400(&'static str),
}

pub struct Reply {
    /// Its thinking comes sealed, as `redacted_thinking`.
    pub sealed: bool,
    /// The model went without thinking, as it may on any request.
    pub unthought: bool,
    pub text: &'static str,
    /// Call id, tool name and arguments.
    pub tool: Option<(&'static str, &'static str, Value)>,
    pub input_tokens: u64,
    /// The input that came from the cache. `input_tokens` does not count it.
    pub cached_tokens: u64,
}

pub fn calls(id: &'static str, tool: &'static str) -> Reply {
    Reply {
        tool: Some((id, tool, json!({}))),
        ..says("")
    }
}

pub fn says(text: &'static str) -> Reply {
    Reply {
        sealed: false,
        unthought: false,
        text,
        tool: None,
        input_tokens: 100,
        cached_tokens: 0,
    }
}

impl Reply {
    pub fn using(mut self, input_tokens: u64) -> Self {
        self.input_tokens = input_tokens;
        self
    }

    pub fn cached(mut self, cached_tokens: u64) -> Self {
        self.cached_tokens = cached_tokens;
        self
    }

    pub fn sealed(mut self) -> Self {
        self.sealed = true;
        self
    }

    pub fn unthought(mut self) -> Self {
        self.unthought = true;
        self
    }

    pub fn with(mut self, arguments: Value) -> Self {
        self.tool.as_mut().unwrap().2 = arguments;
        self
    }
}

/// One request as the endpoint saw it.
#[derive(Clone)]
pub struct Seen {
    /// `main` or `condense`: the two adapters of an assembly.
    pub path: String,
    pub header: bool,
    pub body: Value,
    /// The error it answered with, if it did.
    pub refused: Option<String>,
    /// Signatures that passed the check, and those it dropped when asked to.
    pub kept: Vec<String>,
    pub dropped: Vec<String>,
}

impl Seen {
    pub fn setting(&self) -> &Value {
        &self.body["thinking"]["block_binding"]["prefix_mismatch_behavior"]
    }

    pub fn thinking_sent(&self) -> usize {
        blocks(&self.body)
            .iter()
            .filter(|(_, _, block)| is_thinking(block))
            .count()
    }
}

pub struct Api {
    pub base: String,
    pub seen: Arc<Mutex<Vec<Seen>>>,
}

impl Api {
    pub fn start(endpoint: Endpoint, main: Vec<Reply>, condense: Vec<Reply>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let record = Arc::clone(&seen);
        std::thread::spawn(move || {
            let mut scripts = HashMap::from([
                ("main".to_string(), VecDeque::from(main)),
                ("condense".to_string(), VecDeque::from(condense)),
            ]);
            for socket in listener.incoming() {
                let Ok(mut socket) = socket else { break };
                let (head, body) = read_request(&mut socket);
                let body: Value = serde_json::from_str(&body).unwrap();
                // The product's two adapters share an address.
                let path = if body["system"].to_string().contains("You condense") {
                    "condense"
                } else {
                    head.split('/').nth(1).unwrap_or_default()
                };
                let mut request = Seen {
                    header: head.contains(BETA),
                    path: path.to_string(),
                    body,
                    refused: None,
                    kept: Vec::new(),
                    dropped: Vec::new(),
                };
                let (status, answer) = match judge(endpoint, &mut request) {
                    Ok(()) => {
                        let reply = scripts.get_mut(&request.path).unwrap().pop_front();
                        let reply = reply.expect("the script covers every accepted request");
                        (200, stream(endpoint, &request, &reply))
                    }
                    Err((status, message)) => {
                        request.refused = Some(message.clone());
                        let error = json!({"type": "error", "error": {
                            "type": "invalid_request_error", "message": message}});
                        (status, error.to_string())
                    }
                };
                // Recorded before it is answered, so a test that has the reply
                // also has the request.
                record.lock().unwrap().push(request);
                let _ = write!(
                    socket,
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            }
        });
        Self { base, seen }
    }

    pub fn seen(&self, path: &str) -> Vec<Seen> {
        let seen = self.seen.lock().unwrap();
        seen.iter().filter(|s| s.path == path).cloned().collect()
    }

    pub fn refused(&self, path: &str) -> usize {
        let seen = self.seen(path);
        seen.iter().filter(|s| s.refused.is_some()).count()
    }
}

fn read_request(socket: &mut TcpStream) -> (String, String) {
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut bytes = Vec::new();
    let mut byte = [0];
    while !bytes.ends_with(b"\r\n\r\n") {
        socket.read_exact(&mut byte).unwrap();
        bytes.push(byte[0]);
    }
    let head = String::from_utf8(bytes).unwrap().to_lowercase();
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let mut body = vec![0; length];
    socket.read_exact(&mut body).unwrap();
    (head, String::from_utf8(body).unwrap())
}

pub fn is_thinking(block: &Value) -> bool {
    matches!(
        block["type"].as_str(),
        Some("thinking" | "redacted_thinking")
    )
}

/// Every content block with its place, a plain string counting as one text.
pub fn blocks(body: &Value) -> Vec<(String, Value, Value)> {
    let mut all = Vec::new();
    for (at, message) in body["messages"].as_array().unwrap().iter().enumerate() {
        let content = match &message["content"] {
            Value::String(text) => vec![json!({"type": "text", "text": text})],
            content => content.as_array().unwrap().clone(),
        };
        for (index, block) in content.into_iter().enumerate() {
            let place = format!("messages.{at}.content.{index}");
            all.push((place, message["role"].clone(), block));
        }
    }
    all
}

fn digest(value: &Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string().as_bytes()))[..16].to_string()
}

/// What a thinking block is tied to: `system`, `tools` and the content before
/// it. Cache markers do not count, and neither does other thinking.
fn before(body: &Value, content: &[Value]) -> String {
    let mut system = body["system"].clone();
    for block in system.as_array_mut().into_iter().flatten() {
        block.as_object_mut().unwrap().remove("cache_control");
    }
    digest(&json!([system, body["tools"], content]))
}

/// The documented outcome for one request: accepted, or this error.
fn judge(endpoint: Endpoint, request: &mut Seen) -> Result<(), (u16, String)> {
    let refuse = |message: String| Err((400, message));
    if let Endpoint::Always400(message) = endpoint {
        return refuse(message.to_string());
    }
    if endpoint == Endpoint::NeedsThinking {
        return match tool_turn_without_thinking(&request.body) {
            Some(at) => refuse(format!("messages.{at}: thinking must be passed back")),
            None => Ok(()),
        };
    }
    if request.body["thinking"]["type"] == "disabled" {
        match endpoint {
            Endpoint::AlwaysThinks | Endpoint::RefusesEffort => {
                return refuse(ALWAYS_THINKS.into())
            }
            Endpoint::BetweenTools => return refuse(BETWEEN_TOOLS.into()),
            _ => {}
        }
    }
    if endpoint == Endpoint::RefusesEffort && request.body["output_config"]["effort"] == "low" {
        return refuse("output_config: Extra inputs are not permitted".into());
    }
    if request.body["messages"].as_array().unwrap().last().unwrap()["role"] != "user" {
        return refuse(PREFILL.into());
    }
    let header =
        request.header && !matches!(endpoint, Endpoint::LosesHeader | Endpoint::LosesSetting);
    let mut thinking = request.body["thinking"].clone();
    if endpoint == Endpoint::LosesSetting {
        if let Some(thinking) = thinking.as_object_mut() {
            thinking.remove("block_binding");
        }
    }
    let binding = thinking.get("block_binding");
    if let (Endpoint::RefusesSetting(status), Some(_)) = (endpoint, binding) {
        return Err((status, "unknown field in `thinking`".into()));
    }
    if binding.is_some() && (!header || thinking["type"] != "adaptive") {
        return refuse("thinking.block_binding: Extra inputs are not permitted".into());
    }
    let drop = binding.is_some_and(|b| b["prefix_mismatch_behavior"] == "drop_block");
    let mut content = Vec::new();
    for (place, role, block) in blocks(&request.body) {
        if !is_thinking(&block) {
            content.push(json!([role, block]));
            continue;
        }
        let Some(signature) = block["signature"].as_str().or(block["data"].as_str()) else {
            return refuse(format!("{place}.thinking.signature: Field required"));
        };
        let (prefix, previous) = signature.split_once('.').unwrap();
        // Each block after the first must follow the block it followed when
        // it was produced; earlier ones may be left out.
        let in_order = request
            .kept
            .last()
            .is_none_or(|last| previous == digest(&json!(last)));
        if prefix == before(&request.body, &content) && in_order {
            request.kept.push(signature.to_string());
        } else if drop {
            request.dropped.push(signature.to_string());
        } else {
            return refuse(format!("{place}: {BOUND}"));
        }
    }
    Ok(())
}

/// The first assistant message that calls a tool and does not lead with
/// thinking.
fn tool_turn_without_thinking(body: &Value) -> Option<usize> {
    let messages = body["messages"].as_array().unwrap();
    messages.iter().position(|message| {
        let content = message["content"].as_array();
        content.is_some_and(|content| {
            content.iter().any(|block| block["type"] == "tool_use") && !is_thinking(&content[0])
        })
    })
}

fn stream(endpoint: Endpoint, request: &Seen, reply: &Reply) -> String {
    let mut events = vec![json!({"type": "message_start", "message": {
        "usage": {"input_tokens": reply.input_tokens, "cache_creation_input_tokens": 0,
                  "cache_read_input_tokens": reply.cached_tokens}}})];
    let thinks = request.body["thinking"]["type"] != "disabled" && !reply.unthought;
    let cut = thinks && request.body["max_tokens"].as_u64().unwrap() <= THOUGHT;
    let mut index = 0;
    let mut block = |start: Value, delta: Value| {
        events.push(json!({"type": "content_block_start", "index": index, "content_block": start}));
        if !delta.is_null() {
            events.push(json!({"type": "content_block_delta", "index": index, "delta": delta}));
        }
        events.push(json!({"type": "content_block_stop", "index": index}));
        index += 1;
    };
    if thinks && endpoint == Endpoint::NeedsThinking {
        block(
            json!({"type": "thinking", "thinking": ""}),
            json!({"type": "thinking_delta", "thinking": "a thought"}),
        );
    } else if thinks {
        let content: Vec<Value> = blocks(&request.body)
            .into_iter()
            .filter(|(_, _, block)| !is_thinking(block))
            .map(|(_, role, block)| json!([role, block]))
            .collect();
        let signature = format!(
            "{}.{}",
            before(&request.body, &content),
            digest(&json!(request.kept.last()))
        );
        if reply.sealed {
            block(
                json!({"type": "redacted_thinking", "data": signature}),
                Value::Null,
            );
        } else {
            block(
                json!({"type": "thinking", "thinking": "", "signature": ""}),
                json!({"type": "signature_delta", "signature": signature}),
            );
        }
    }
    if !cut && !reply.text.is_empty() {
        block(
            json!({"type": "text", "text": ""}),
            json!({"type": "text_delta", "text": reply.text}),
        );
    }
    if let (false, Some((id, tool, arguments))) = (cut, &reply.tool) {
        block(
            json!({"type": "tool_use", "id": id, "name": tool, "input": {}}),
            json!({"type": "input_json_delta", "partial_json": arguments.to_string()}),
        );
    }
    let stop = if cut {
        "max_tokens"
    } else if reply.tool.is_some() {
        "tool_use"
    } else {
        "end_turn"
    };
    events.push(json!({"type": "message_delta", "delta": {"stop_reason": stop}}));
    events.push(json!({"type": "message_stop"}));
    events
        .iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect()
}
