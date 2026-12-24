//! What a shipped profile does to a request: the output limit and the thinking
//! level in the formats the model is served in. The rules that Lattice has for
//! single services come on top and are tested with the adapters.

#[path = "common/own_home.rs"]
mod own_home;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;

use lattice::preset::{self, PresetConfig};
use lattice::{core_events as ce, EventDraft, Kernel, KernelOptions};
use serde_json::{json, Value};

/// With the formats that setup offers for its provider. The Chat format is left
/// out where it is of no use: OpenAI takes no tools with a thinking level there,
/// and Anthropic no level.
const MODELS: &[(&str, &[&str])] = &[
    ("claude-fable-5-2", &["anthropic"]),
    ("claude-opus-5-6", &["anthropic"]),
    ("claude-sonnet-5-6", &["anthropic"]),
    ("claude-haiku-5-5", &["anthropic"]),
    ("claude-opus-5-5", &["anthropic"]),
    ("claude-sonnet-5-5", &["anthropic"]),
    ("gpt-6.3-astra", &["responses"]),
    ("gpt-6.2-sol", &["responses"]),
    ("gpt-6.1-terra", &["responses"]),
    ("gpt-6-luna", &["responses"]),
    ("gemini-4-neon", &["interactions", "openai"]),
    ("gemini-4-carbon", &["interactions", "openai"]),
    ("gemini-3.8-flash", &["interactions", "openai"]),
    ("deepseek-flash", &["openai", "anthropic", "responses"]),
    ("deepseek-v4-flash", &["openai", "anthropic", "responses"]),
    ("deepseek-v4-pro", &["openai", "anthropic", "responses"]),
    ("kimi-k3.1-pro", &["openai", "anthropic", "responses"]),
    ("glm-5.4", &["openai", "responses"]),
    ("glm-5.3-flash", &["openai", "responses"]),
    ("qwen4-max", &["openai", "anthropic", "responses"]),
    ("MiniMax-M4", &["anthropic", "openai", "responses"]),
    ("grok-4.7", &["responses", "openai"]),
];

/// The body of the first request that this model gets.
fn request(model: &str, adapter: &str, thinking: Value) -> Value {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let base_url = format!("http://{}", server.local_addr().unwrap());
    let received = std::thread::spawn(move || {
        let (stream, _) = server.accept().unwrap();
        let mut reader = BufReader::new(stream);
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse().unwrap();
                }
            }
            if line.trim().is_empty() {
                break;
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        // Not 400: that can be about the form, and an adapter may try another.
        let refusal =
            "HTTP/1.1 401 Unauthorized\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}";
        reader.into_inner().write_all(refusal.as_bytes()).unwrap();
        serde_json::from_slice::<Value>(&body).unwrap()
    });
    let cfg = PresetConfig {
        adapter: adapter.into(),
        model: model.into(),
        entry_id: Some("mine".into()),
        base_url,
        key_env: "PROFILE_TEST_KEY".into(),
        profile: None,
        catalog_problems: vec![],
        workspace: None,
        context_window: 1_000_000,
        usage_input_field: "input_tokens".into(),
        system: "test".into(),
        scripted: None,
        thinking: Some(thinking),
        overlay: None,
        assembly: None,
        mcp: None,
    };
    let (registry, mut factories, assembly) = preset::standard(&cfg).unwrap();
    let options = KernelOptions::default();
    let mut kernel = Kernel::start(&assembly, &registry, &mut factories, options).unwrap();
    let message = EventDraft::new(ce::USER_MESSAGE, &[], json!({"text": "hello"}));
    kernel.injector("ui").emit("user", message);
    kernel.run_until_quiescent().unwrap();
    received.join().unwrap()
}

#[test]
fn a_request_has_the_limit_and_a_level_of_the_model_in_every_format() {
    if own_home::ran_in_own_home() {
        return;
    }
    std::env::set_var("PROFILE_TEST_KEY", "synthetic");
    for (model, adapters) in MODELS {
        let profile = lattice::profile::lookup(model).unwrap();
        let levels: Vec<_> = profile["effort"].as_array().unwrap().iter().collect();
        let weakest = levels.iter().find(|level| **level != "none").unwrap();
        let strongest = levels.last().unwrap();
        for adapter in *adapters {
            for (asked, sent) in [("low", weakest), ("max", strongest)] {
                let body = request(model, adapter, json!(asked));
                let (limit, level) = match *adapter {
                    "anthropic" => ("/max_tokens", "/output_config/effort"),
                    "openai" => ("/max_tokens", "/reasoning_effort"),
                    "responses" => ("/max_output_tokens", "/reasoning/effort"),
                    _ => (
                        "/generation_config/max_output_tokens",
                        "/generation_config/thinking_level",
                    ),
                };
                let of = |place: &str| body.pointer(place).cloned().unwrap_or_default();
                let place = format!("{model} {adapter} {asked}");
                assert_eq!(body["model"], *model);
                assert_eq!(of(limit), profile["maxOutputTokens"], "{place}");
                assert_eq!(of(level), **sent, "{place}");
            }
        }
    }
}

/// A profile that nobody listed above would go out untested.
#[test]
fn every_shipped_profile_is_in_the_list() {
    let files = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/profiles")).unwrap();
    let files = files.map(|file| file.unwrap().file_name().into_string().unwrap());
    let mut files: Vec<_> = files
        .map(|file| file.strip_suffix(".json").unwrap().to_owned())
        .collect();
    // Older than this list, and covered elsewhere
    files.retain(|file| file != "claude-sonnet-5");
    files.sort();
    let mut listed: Vec<_> = MODELS.iter().map(|(model, _)| model.to_string()).collect();
    listed.sort();
    assert_eq!(files, listed);
    for model in listed {
        assert!(
            lattice::profile::lookup(&model).is_some(),
            "{model} is not built in"
        );
    }
}

/// The numbers are in two places, and a slip in one of them shows here.
#[test]
fn both_guides_say_what_the_profiles_do() {
    for guide in [
        include_str!("../docs/guides/model-providers.md"),
        include_str!("../docs/guides/model-providers.zh-CN.md"),
    ] {
        let mut seen = Vec::new();
        for line in guide.lines() {
            let cells: Vec<_> = line.trim_matches('|').split('|').map(str::trim).collect();
            let number = |cell: &str| cell.replace(',', "").parse::<u64>().ok();
            let [_, models, window, output, levels] = cells[..] else {
                continue;
            };
            let (Some(window), Some(output)) = (number(window), number(output)) else {
                continue;
            };
            let levels: Vec<_> = levels.split([',', '、']).map(str::trim).collect();
            for model in models.split('`').skip(1).step_by(2) {
                let profile = lattice::profile::lookup(model).unwrap();
                assert_eq!(profile["contextWindow"], window, "{model}");
                assert_eq!(profile["maxOutputTokens"], output, "{model}");
                assert_eq!(profile["effort"], json!(levels), "{model}");
                // The only one that the text says it of
                assert_eq!(
                    profile["acceptsImages"],
                    model != "deepseek-v4-pro",
                    "{model}"
                );
                seen.push(model.to_owned());
            }
        }
        seen.sort();
        let mut listed: Vec<_> = MODELS.iter().map(|(model, _)| model.to_string()).collect();
        listed.sort();
        assert_eq!(seen, listed);
    }
}
