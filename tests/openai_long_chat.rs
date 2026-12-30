//! Long conversations with services other than Anthropic, in the standard
//! assembly: Chat Completions, Responses, and the Messages format of others.
//!
//! The service is played locally, by what the providers document and what people
//! report. It is not evidence of what a real one does beyond that. The adapters
//! go by the address, so each test keeps the real one and makes this service the
//! proxy for it. The address is `http`, so that the proxy sees the request.

#[path = "common/own_home.rs"]
mod own_home;
#[path = "openai_long_chat/round_limit.rs"]
mod round_limit;
#[path = "openai_long_chat/system_prompt.rs"]
mod system_prompt;

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lattice::components::context_gate;
use lattice::core_events as ce;
use lattice::preset::{standard, PresetConfig, StandardAssembly};
use lattice::{EventDraft, Kernel, KernelOptions};
use serde_json::{json, Value};

const KEY: &str = "LATTICE_OPENAI_LONG_CHAT_TEST_KEY";
const SUMMARY: &str = "Done: read four times\nState: idle\nOpen: none\nFacts: none";

/// A service with one model.
#[derive(Clone, Copy)]
struct Service {
    /// The efforts it takes, weakest first. It answers 400 to any other.
    efforts: &'static [&'static str],
    /// How much it thinks when a request does not say.
    default: &'static str,
    /// It has a `thinking` field that can say `disabled`, as DeepSeek does.
    /// Kimi K3 has none.
    switch: bool,
    /// Input and output limit together may not be more than this.
    window: u64,
    /// It counts this many tokens for each byte of a request. With 0, it says
    /// what the script says.
    per_byte: u64,
    /// Another reason to refuse a request, in the words of the service.
    refuses: fn(&Value) -> Option<&'static str>,
    /// The status of a refusal.
    refusal: u16,
}

/// Like Kimi K3.1 Pro.
const ALWAYS_THINKS: Service = Service {
    efforts: &["low", "high", "max"],
    default: "max",
    switch: false,
    window: 2_000_000,
    per_byte: 0,
    refuses: |_| None,
    refusal: 400,
};

/// Like Qwen4 Max in the OpenAI formats.
const CAN_STOP: Service = Service {
    efforts: &["none", "low", "high", "xhigh"],
    default: "high",
    ..ALWAYS_THINKS
};

/// Like the default model.
const DEEPSEEK: Service = Service {
    efforts: &["none", "low", "high", "max"],
    default: "high",
    switch: true,
    window: 1_048_576,
    ..ALWAYS_THINKS
};

/// What a model spends on thinking, out of its output limit. The least is more
/// than the 1024 tokens a summary once had, the most is more than 8192.
fn thought(effort: &str) -> u64 {
    match effort {
        "none" => 0,
        "low" => 1500,
        "medium" => 4000,
        _ => 20_000,
    }
}

/// The reply to a request of this many tokens.
struct Reply {
    input: u64,
    text: &'static str,
    /// It reads a file, in a call with this id.
    reads: Option<(&'static str, &'static str)>,
    /// It is the sealed state that OpenAI's own compaction returns.
    sealed: bool,
}

fn says(text: &'static str) -> Reply {
    Reply {
        input: 100,
        text,
        reads: None,
        sealed: false,
    }
}

fn reads(id: &'static str) -> Reply {
    reads_file(id, "notes.txt")
}

fn reads_file(id: &'static str, file: &'static str) -> Reply {
    Reply {
        reads: Some((id, file)),
        ..says("")
    }
}

impl Reply {
    fn at(mut self, input: u64) -> Self {
        self.input = input;
        self
    }
}

/// One request as the service saw it.
#[derive(Clone, Debug)]
struct Seen {
    summary: bool,
    body: Value,
    input: u64,
    refused: bool,
}

impl Seen {
    fn effort(&self) -> Option<&str> {
        [
            &self.body["reasoning_effort"],
            &self.body["reasoning"]["effort"],
            &self.body["output_config"]["effort"],
        ]
        .into_iter()
        .find_map(Value::as_str)
    }

    /// OpenAI's own compaction, which an item at the end of the input asks for.
    fn compacts(&self) -> bool {
        let last = self.body["input"].as_array().and_then(|input| input.last());
        last.is_some_and(|item| item["type"] == "compaction_trigger")
    }

    /// The output limit. Only that compaction may come without one.
    fn limit(&self) -> Option<u64> {
        let inner = &self.body["generation_config"];
        let limit = [
            &self.body["max_tokens"],
            &self.body["max_output_tokens"],
            &inner["max_output_tokens"],
        ]
        .into_iter()
        .find_map(Value::as_u64);
        assert!(limit.is_some() || self.compacts(), "{}", self.body);
        limit
    }

    fn most(&self) -> u64 {
        self.limit().unwrap()
    }
}

impl Service {
    /// What the model spends on thinking, or why the request is refused.
    fn judge(&self, seen: &Seen) -> Result<u64, String> {
        let switch = &seen.body["thinking"];
        if !switch.is_null() && !self.switch {
            return Err("unknown parameter: thinking".into());
        }
        if let Some(why) = (self.refuses)(&seen.body) {
            return Err(why.into());
        }
        // In the words of OpenAI, 2026-12-29
        if seen.compacts() && seen.limit().is_some_and(|most| most < 20_000) {
            return Err(
                "'compaction_trigger' requires 'max_output_tokens' to be at least 20000 when \
                 specified."
                    .into(),
            );
        }
        let effort = match seen.effort() {
            _ if switch["type"] == "disabled" => "none",
            Some(word) if self.efforts.contains(&word) => word,
            Some(word) => return Err(format!("unsupported effort: {word}")),
            None => self.default,
        };
        // In the words people report from DeepSeek:
        // <https://github.com/can1357/oh-my-pi/issues/13135>.
        let (window, input, most) = (self.window, seen.input, seen.limit().unwrap_or(0));
        if input + most > window {
            let all = input + most;
            return Err(format!(
                "This model's maximum context length is {window} tokens. However, you requested \
                 {all} tokens ({input} in the messages, {most} in the completion). Please reduce \
                 the length of the messages or completion."
            ));
        }
        Ok(thought(effort))
    }

    fn start(self, main: Vec<Reply>, summaries: Vec<Reply>) -> Played {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let record = Arc::clone(&seen);
        std::thread::spawn(move || {
            let mut scripts = [VecDeque::from(main), VecDeque::from(summaries)];
            for socket in listener.incoming() {
                let Ok(mut socket) = socket else { break };
                let (head, body) = read_request(&mut socket);
                let stream = match head.split_whitespace().nth(1).unwrap() {
                    path if path.ends_with("/chat/completions") => chat_stream,
                    path if path.ends_with("/responses") => responses_stream,
                    path if path.ends_with("/v1/messages") => messages_stream,
                    path if path.ends_with("/interactions") => interactions_stream,
                    path => panic!("unexpected address: {path}"),
                };
                let told = [&body["messages"][0], &body["instructions"], &body["system"]];
                let told = told.iter().any(|t| t.to_string().contains("You condense"));
                let mut request = Seen {
                    summary: false,
                    input: 0,
                    body,
                    refused: false,
                };
                request.summary = told || request.compacts();
                let script = &mut scripts[usize::from(request.summary)];
                let next = script.front().expect("the script covers every request");
                request.input = match self.per_byte {
                    0 => next.input,
                    tokens => tokens * request.body.to_string().len() as u64,
                };
                let (status, answer) = match self.judge(&request) {
                    Ok(thought) => {
                        let reply = script.pop_front().unwrap().at(request.input);
                        let cut = request.limit().is_some_and(|most| thought >= most);
                        let cut = cut && !reply.sealed;
                        (200, stream(&reply, cut))
                    }
                    Err(message) => {
                        request.refused = true;
                        let answer = json!({"error": {"message": message}});
                        (self.refusal, answer.to_string())
                    }
                };
                record.lock().unwrap().push(request);
                let _ = write!(
                    socket,
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            }
        });
        Played { address, seen }
    }
}

struct Played {
    address: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

fn read_request(socket: &mut TcpStream) -> (String, Value) {
    let wait = Some(Duration::from_secs(10));
    socket.set_read_timeout(wait).unwrap();
    let mut bytes = Vec::new();
    let mut byte = [0];
    while !bytes.ends_with(b"\r\n\r\n") {
        socket.read_exact(&mut byte).unwrap();
        bytes.push(byte[0]);
    }
    let head = String::from_utf8(bytes).unwrap().to_lowercase();
    let mut lines = head.lines();
    let length = lines.find_map(|line| line.strip_prefix("content-length:"));
    let mut body = vec![0; length.unwrap().trim().parse().unwrap()];
    socket.read_exact(&mut body).unwrap();
    (head, serde_json::from_slice(&body).unwrap())
}

fn arguments(file: &str) -> String {
    json!({"path": file}).to_string()
}

fn sse(events: &[Value]) -> String {
    let events = events.iter().map(|event| format!("data: {event}\n\n"));
    events.collect()
}

/// Each of these ends with nothing but thought if the limit cuts it off.
fn chat_stream(reply: &Reply, cut: bool) -> String {
    let (delta, end) = match reply.reads {
        _ if cut => (json!({}), "length"),
        Some((id, file)) => {
            let function = json!({"name": "Read", "arguments": arguments(file)});
            let call = json!({"index": 0, "id": id, "type": "function", "function": function});
            (json!({"tool_calls": [call]}), "tool_calls")
        }
        None => (json!({"content": reply.text}), "stop"),
    };
    sse(&[
        json!({"choices": [{"index": 0, "delta": delta, "finish_reason": null}]}),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": end}]}),
        json!({"choices": [], "usage": {"prompt_tokens": reply.input, "completion_tokens": 1}}),
    ])
}

fn responses_stream(reply: &Reply, cut: bool) -> String {
    let output = match reply.reads {
        _ if reply.sealed => json!([{"type": "compaction", "encrypted_content": "sealed"}]),
        _ if cut => json!([]),
        Some((id, file)) => {
            json!([{"type": "function_call", "id": format!("fc_{id}"), "call_id": id,
            "name": "Read", "arguments": arguments(file), "status": "completed"}])
        }
        None => json!([{"type": "message", "role": "assistant", "status": "completed",
            "content": [{"type": "output_text", "text": reply.text}]}]),
    };
    let status = if cut { "incomplete" } else { "completed" };
    let usage = json!({"input_tokens": reply.input, "output_tokens": 1});
    let response = json!({"status": status, "output": output, "usage": usage});
    sse(&[json!({"type": format!("response.{status}"), "response": response})])
}

fn messages_stream(reply: &Reply, cut: bool) -> String {
    let text = json!({"type": "text", "text": ""});
    let (start, delta, end) = match reply.reads {
        _ if cut => (
            text,
            json!({"type": "text_delta", "text": ""}),
            "max_tokens",
        ),
        Some((id, file)) => (
            json!({"type": "tool_use", "id": id, "name": "Read", "input": {}}),
            json!({"type": "input_json_delta", "partial_json": arguments(file)}),
            "tool_use",
        ),
        None => (
            text,
            json!({"type": "text_delta", "text": reply.text}),
            "end_turn",
        ),
    };
    sse(&[
        json!({"type": "message_start", "message": {"usage": {"input_tokens": reply.input}}}),
        json!({"type": "content_block_start", "index": 0, "content_block": start}),
        json!({"type": "content_block_delta", "index": 0, "delta": delta}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({"type": "message_delta", "delta": {"stop_reason": end}}),
        json!({"type": "message_stop"}),
    ])
}

fn interactions_stream(reply: &Reply, cut: bool) -> String {
    let (step, delta, status) = match reply.reads {
        _ if cut => (json!({"type": "model_output"}), None, "incomplete"),
        Some((id, file)) => (
            json!({"type": "function_call", "id": id, "name": "Read", "arguments": {}}),
            Some(json!({"type": "arguments_delta", "arguments": arguments(file)})),
            "requires_action",
        ),
        None => (
            json!({"type": "model_output"}),
            Some(json!({"type": "text", "text": reply.text})),
            "completed",
        ),
    };
    let usage = json!({"total_input_tokens": reply.input, "total_output_tokens": 1});
    let mut events = vec![json!({"event_type": "step.start", "index": 0, "step": step})];
    events.extend(delta.map(|d| json!({"event_type": "step.delta", "index": 0, "delta": d})));
    events.extend([
        json!({"event_type": "step.stop", "index": 0}),
        json!({"event_type": "interaction.completed", "interaction": {"status": status, "usage": usage}}),
    ]);
    sse(&events)
}

/// Send every request of this process to the service, whatever the environment
/// says about proxies. Any of these would win over the one set here, and lead to
/// the real address.
fn send_everything_to(service: &Played) {
    for name in [
        "HTTP_PROXY",
        "ALL_PROXY",
        "all_proxy",
        "NO_PROXY",
        "no_proxy",
    ] {
        std::env::remove_var(name);
    }
    std::env::set_var("http_proxy", &service.address);
}

struct Chat {
    kernel: Kernel,
    seen: Arc<Mutex<Vec<Seen>>>,
    notes: Arc<Mutex<Vec<String>>>,
    _dir: tempfile::TempDir,
}

impl Chat {
    /// Once in a process: it goes by the environment. Without a profile, the
    /// one that ships for the model counts.
    fn start(service: Played, format: &str, base: &str, model: &str, profile: Value) -> Self {
        Self::start_in(service, format, base, model, profile, |cfg, _| {
            standard(cfg).unwrap()
        })
    }

    /// `assembly` also gets the working directory.
    fn start_in(
        service: Played,
        format: &str,
        base: &str,
        model: &str,
        profile: Value,
        assembly: fn(&PresetConfig, &str) -> StandardAssembly,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for (file, lines) in [("notes.txt", 1), ("book.txt", 300), ("page.txt", 17)] {
            let text = format!("{}\n", "words ".repeat(16)).repeat(lines);
            std::fs::write(dir.path().join(file), text).unwrap();
        }
        // Or the rules of this repository would be part of every request.
        std::env::set_current_dir(dir.path()).unwrap();
        send_everything_to(&service);
        for (name, value) in [
            (KEY, "synthetic"),
            ("LATTICE_ADAPTER", format),
            ("LATTICE_MODEL", model),
            ("LATTICE_BASE_URL", base),
            ("LATTICE_API_KEY_ENV", KEY),
            ("LATTICE_WORKSPACE", dir.path().to_str().unwrap()),
        ] {
            std::env::set_var(name, value);
        }
        let mut cfg = PresetConfig::from_env();
        if !profile.is_null() {
            cfg.profile = Some(profile);
        }
        let root = dir.path().canonicalize().unwrap();
        let (registry, mut factories, assembly) = assembly(&cfg, root.to_str().unwrap());
        let options = KernelOptions::default();
        let mut kernel = Kernel::start(&assembly, &registry, &mut factories, options).unwrap();
        let notes: Arc<Mutex<Vec<String>>> = Arc::default();
        let heard = Arc::clone(&notes);
        // Like a frontend: notices of background work are not for the person.
        kernel.set_notice_handler(move |_, payload| {
            if let (Some(note), None) = (payload["note"].as_str(), payload.get("purpose")) {
                heard.lock().unwrap().push(note.to_string());
            }
        });
        Self {
            kernel,
            seen: service.seen,
            notes,
            _dir: dir,
        }
    }

    /// The answer, or how the turn ended without one.
    fn say(&mut self, text: &str) -> Result<String, String> {
        self.kernel.injector("ui").emit(
            "user",
            EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": text})),
        );
        self.kernel.run_until_quiescent().unwrap();
        let events = self.kernel.log().replay(1).unwrap();
        let reply = events.iter().rfind(|e| e.event_type == ce::OUTPUT_REPLY);
        let reply = &reply.expect("the turn ended").payload;
        let text = reply["text"].as_str().map(str::to_string);
        text.ok_or_else(|| reply.to_string())
    }

    fn summaries(&self) -> usize {
        let events = self.kernel.log().replay(1).unwrap();
        let summaries = events
            .iter()
            .filter(|e| e.event_type == context_gate::SUMMARY);
        summaries.count()
    }

    fn seen(&self, summary: bool) -> Vec<Seen> {
        let seen = self.seen.lock().unwrap();
        let seen = seen.iter().filter(|s| s.summary == summary);
        seen.cloned().collect()
    }

    fn notes(&self) -> Vec<String> {
        self.notes.lock().unwrap().clone()
    }
}

/// A window of 1M tokens and these efforts, if any.
fn profile(format: &str, efforts: &[&str]) -> Value {
    let input = match format {
        "openai" => "prompt_tokens",
        _ => "input_tokens",
    };
    let mut profile = json!({"contextWindow": 1_000_000, "maxOutputTokens": 131_072,
        "usageFields": {"input": input}});
    if !efforts.is_empty() {
        profile["effort"] = json!(efforts);
    }
    profile
}

/// The conversation passes the threshold, is summarized and goes on. Returns
/// the request for the summary.
fn is_summarized(service: Service, format: &str, base: &str, declared: &[&str]) -> Option<Seen> {
    if own_home::ran_in_own_home() {
        return None;
    }
    let main = vec![
        reads("a"),
        reads("b"),
        reads("c"),
        reads("d").at(930_000),
        says("read four times"),
        says("and once more"),
    ];
    let service = service.start(main, vec![says(SUMMARY)]);
    let profile = profile(format, declared);
    let mut chat = Chat::start(service, format, base, "fixture", profile);
    let reply = chat.say("read the notes");
    assert_eq!(reply.as_deref(), Ok("read four times"));
    assert_eq!(chat.summaries(), 1);
    assert_eq!(chat.say("again").as_deref(), Ok("and once more"));
    let mut requests = chat.seen(true);
    assert_eq!(requests.len(), 1);
    let request = requests.remove(0);
    assert_eq!(request.most(), 8192);
    // The person did not ask for a summary without thinking.
    let off = |note: &String| note.contains("still thinks");
    assert!(!chat.notes().iter().any(off), "{:?}", chat.notes());
    Some(request)
}

const KIMI: &str = "http://api.moonshot.ai/v1";

#[test]
fn a_model_that_always_thinks_writes_its_summary_over_chat() {
    let efforts = ALWAYS_THINKS.efforts;
    if let Some(asked) = is_summarized(ALWAYS_THINKS, "openai", KIMI, efforts) {
        assert_eq!(asked.effort(), Some("low"));
    }
}

#[test]
fn a_model_that_always_thinks_writes_its_summary_over_responses() {
    let efforts = ALWAYS_THINKS.efforts;
    if let Some(asked) = is_summarized(ALWAYS_THINKS, "responses", KIMI, efforts) {
        assert_eq!(asked.effort(), Some("low"));
    }
}

#[test]
fn a_model_that_always_thinks_writes_its_summary_over_messages() {
    let (efforts, base) = (ALWAYS_THINKS.efforts, "http://api.moonshot.ai/anthropic");
    if let Some(asked) = is_summarized(ALWAYS_THINKS, "anthropic", base, efforts) {
        assert_eq!(asked.effort(), Some("low"));
    }
}

const QWEN: &str = "http://dashscope.aliyuncs.com/compatible-mode/v1";

#[test]
fn a_model_that_can_stop_thinking_writes_its_summary_over_chat() {
    if let Some(asked) = is_summarized(CAN_STOP, "openai", QWEN, CAN_STOP.efforts) {
        assert_eq!(asked.effort(), Some("none"));
    }
}

#[test]
fn a_model_that_can_stop_thinking_writes_its_summary_over_responses() {
    if let Some(asked) = is_summarized(CAN_STOP, "responses", QWEN, CAN_STOP.efforts) {
        assert_eq!(asked.effort(), Some("none"));
    }
}

/// Nothing is guessed about it, but the summary has more room.
#[test]
fn a_model_without_efforts_is_told_nothing_about_thinking() {
    let service = Service {
        default: "medium",
        ..ALWAYS_THINKS
    };
    if let Some(asked) = is_summarized(service, "openai", KIMI, &[]) {
        assert_eq!(asked.effort(), None);
        assert!(asked.body.get("thinking").is_none());
    }
}

/// Somebody turned thinking off for a model that always thinks.
fn thinks_a_little(format: &str, base: &str) {
    if own_home::ran_in_own_home() {
        return;
    }
    std::env::set_var("LATTICE_THINKING", "off");
    let service = ALWAYS_THINKS.start(vec![says("hello"), says("hello again")], vec![]);
    let profile = profile(format, ALWAYS_THINKS.efforts);
    let mut chat = Chat::start(service, format, base, "fixture", profile);
    assert_eq!(chat.say("hi").as_deref(), Ok("hello"));
    assert_eq!(chat.say("hi again").as_deref(), Ok("hello again"));
    let seen = chat.seen(false);
    let efforts: Vec<_> = seen.iter().map(Seen::effort).collect();
    assert_eq!(efforts, [Some("low"), Some("low")]);
    assert_eq!(
        chat.notes(),
        ["the levels of this model have no `none`, so it still thinks, at `low`, the lowest"]
    );
}

#[test]
fn thinking_turned_off_is_the_least_there_is_over_chat() {
    thinks_a_little("openai", KIMI);
}

/// OpenAI's own endpoint, where such models refuse `none`.
#[test]
fn thinking_turned_off_is_the_least_there_is_over_responses() {
    thinks_a_little("responses", "http://api.openai.com/v1");
}

#[test]
fn thinking_turned_off_is_the_least_there_is_over_messages() {
    thinks_a_little("anthropic", "http://api.moonshot.ai/anthropic");
}

/// The default model, with nothing set. Its output limit is counted toward the
/// window, so a request is refused long before a summary is due.
#[test]
fn deepseek_goes_on_until_a_summary_is_due_and_after_it() {
    if own_home::ran_in_own_home() {
        return;
    }
    // Long results first, so that the summary replaces them. Then short ones,
    // more than it takes to get there from any likely size of the prompt.
    let mut main = Vec::new();
    main.extend(["a", "b", "c", "d"].map(|id| reads_file(id, "book.txt")));
    let short = [
        "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r",
    ];
    main.extend(short.map(|id| reads_file(id, "page.txt")));
    main.extend([says("read them all"), says("and once more")]);
    let service = Service {
        per_byte: 8,
        ..DEEPSEEK
    };
    let service = service.start(main, vec![says(SUMMARY)]);
    let base = "http://api.deepseek.com";
    let mut chat = Chat::start(service, "openai", base, "deepseek-v4-flash", Value::Null);
    let reply = chat.say("read everything");
    assert_eq!(reply.as_deref(), Ok("read them all"));
    assert_eq!(chat.summaries(), 1);
    assert_eq!(chat.say("again").as_deref(), Ok("and once more"));

    let seen = chat.seen.lock().unwrap().clone();
    let summary = seen.iter().position(|s| s.summary).unwrap();
    assert_eq!(seen[summary].effort(), Some("none"));
    let (before, after) = (&seen[..summary], &seen[summary + 1..]);
    let full = 393_216;
    let refused: Vec<_> = (0..seen.len()).filter(|at| seen[*at].refused).collect();
    assert_eq!(refused.len(), 1, "it learns from the first");
    let (whole, crowded) = before.split_at(refused[0] + 1);
    assert!(whole.iter().all(|s| s.most() == full));
    let half = (DEEPSEEK.window - crowded[0].input) / 2;
    assert_eq!(crowded[0].most(), half);
    // Until the summary there is ever less room, and then more again.
    assert!(crowded.len() > 3);
    assert!(crowded.windows(2).all(|s| s[1].most() <= s[0].most()));
    assert!(after.iter().all(|s| s.most() > half), "{after:?}");
}

#[test]
fn an_input_that_does_not_fit_is_reported_at_once() {
    if own_home::ran_in_own_home() {
        return;
    }
    let service = DEEPSEEK.start(vec![says("never").at(1_047_000)], vec![]);
    let base = "http://api.deepseek.com";
    let mut chat = Chat::start(service, "openai", base, "deepseek-v4-flash", Value::Null);
    let ended = chat.say("hi").unwrap_err();
    assert!(ended.contains("maximum context length"), "{ended}");
    assert_eq!(chat.seen(false).len(), 1);
}

/// Nobody asked for a summary, so its notices are not for the person either.
#[test]
fn a_run_without_a_terminal_says_nothing_about_a_summary() {
    if own_home::ran_in_own_home() {
        return;
    }
    let main = vec![
        reads("a"),
        reads("b"),
        reads("c"),
        reads("d").at(930_000),
        says("read four times"),
    ];
    let service = ALWAYS_THINKS.start(main, vec![says(SUMMARY)]);
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("notes.txt"), "the notes").unwrap();
    send_everything_to(&service);
    let ran = std::process::Command::new(env!("CARGO_BIN_EXE_lattice"))
        .args(["-p", "read the notes"])
        .current_dir(dir.path())
        .envs([
            (KEY, "synthetic"),
            ("LATTICE_ADAPTER", "openai"),
            ("LATTICE_MODEL", "kimi-k3.1-pro"),
            ("LATTICE_BASE_URL", KIMI),
            ("LATTICE_API_KEY_ENV", KEY),
        ])
        .output()
        .unwrap();
    let told = String::from_utf8_lossy(&ran.stderr);
    assert_eq!(
        String::from_utf8_lossy(&ran.stdout).trim(),
        "read four times",
        "{told}"
    );
    let seen = service.seen.lock().unwrap();
    let efforts: Vec<_> = seen.iter().map(|s| (s.summary, s.effort())).collect();
    assert!(efforts.contains(&(true, Some("low"))) && efforts.contains(&(false, Some("high"))));
    assert!(!told.contains("thinks"), "{told}");
}
