//! The Messages API of Claude, played locally from its documentation.
//!
//! It signs every thinking block over the system prompt, tools and messages
//! before it, and refuses a request that sends a block back after any of those
//! changed
//! (<https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks>).
//!
//! It is not evidence of what the real endpoint does beyond what is written
//! there.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const BETA: &str = "thinking-binding-controls-2026-08-01";
pub const BOUND: &str = "Invalid `signature` in `thinking` block. The block is bound to a different conversation. Remove the block, or set `thinking.block_binding.prefix_mismatch_behavior` to \"drop_block\".";
pub const SUMMARY: &str = "Done: looked twice\nState: idle\nOpen: none\nFacts: none";

#[derive(Clone, Copy, PartialEq)]
pub enum Endpoint {
    /// The API itself, or a gateway that forwards everything.
    Direct,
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
    pub text: &'static str,
    pub tool: Option<(&'static str, &'static str)>,
    pub input_tokens: u64,
}

pub fn calls(id: &'static str, tool: &'static str) -> Reply {
    Reply {
        sealed: false,
        text: "",
        tool: Some((id, tool)),
        input_tokens: 100,
    }
}

pub fn says(text: &'static str) -> Reply {
    Reply {
        sealed: false,
        text,
        tool: None,
        input_tokens: 100,
    }
}

impl Reply {
    pub fn using(mut self, input_tokens: u64) -> Self {
        self.input_tokens = input_tokens;
        self
    }

    pub fn sealed(mut self) -> Self {
        self.sealed = true;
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
                let path = head.split('/').nth(1).unwrap_or_default().to_string();
                let mut request = Seen {
                    header: head.contains(BETA),
                    body: serde_json::from_str(&body).unwrap(),
                    path,
                    refused: None,
                    kept: Vec::new(),
                    dropped: Vec::new(),
                };
                let (status, answer) = match judge(endpoint, &mut request) {
                    Ok(()) => {
                        let reply = scripts.get_mut(&request.path).unwrap().pop_front();
                        let reply = reply.expect("the script covers every accepted request");
                        (200, stream(&request, &reply))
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
///
/// One rule is left out: most models that run this check also refuse
/// `thinking: disabled`. With thinking off, this is Claude Haiku 5.5.
fn judge(endpoint: Endpoint, request: &mut Seen) -> Result<(), (u16, String)> {
    let refuse = |message: String| Err((400, message));
    if let Endpoint::Always400(message) = endpoint {
        return refuse(message.to_string());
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

fn stream(request: &Seen, reply: &Reply) -> String {
    let mut events = vec![json!({"type": "message_start", "message": {
        "usage": {"input_tokens": reply.input_tokens}}})];
    let mut index = 0;
    let mut block = |start: Value, delta: Value| {
        events.push(json!({"type": "content_block_start", "index": index, "content_block": start}));
        if !delta.is_null() {
            events.push(json!({"type": "content_block_delta", "index": index, "delta": delta}));
        }
        events.push(json!({"type": "content_block_stop", "index": index}));
        index += 1;
    };
    if request.body["thinking"]["type"] != "disabled" {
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
    if !reply.text.is_empty() {
        block(
            json!({"type": "text", "text": ""}),
            json!({"type": "text_delta", "text": reply.text}),
        );
    }
    if let Some((id, tool)) = reply.tool {
        block(
            json!({"type": "tool_use", "id": id, "name": tool, "input": {}}),
            json!({"type": "input_json_delta", "partial_json": "{}"}),
        );
    }
    let stop = if reply.tool.is_some() {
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
