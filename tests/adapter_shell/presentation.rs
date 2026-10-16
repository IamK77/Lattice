//! Display hints survive the real HTTP adapters, independently of purpose.
use super::*;
use lattice::components::responses_model;

#[test]
fn no_tool_choice_excludes_configured_native_tools_as_well_as_function_tools() {
    ensure_key();
    for disabled in [false, true] {
        for candidate in transport_candidates().into_iter().rev() {
            let name = candidate.manifest.name.clone();
            let mut factory = candidate.factory;
            let candidate = Candidate {
                manifest: candidate.manifest,
                factory: Box::new(move |config| {
                    let mut config = config.cloned().unwrap_or_else(|| json!({}));
                    config["nativeWebSearch"] = json!(true);
                    config["nativeImageGeneration"] = json!(true);
                    factory(Some(&config))
                }),
            };
            let (url, _, bodies) = fake_api(vec![Canned::Sse(happy_sse(&name))]);
            let result = run_call_prepared(
                candidate,
                &url,
                None,
                KernelOptions::default(),
                |_, ask| {
                    ask["presentation"] = json!("hidden");
                    ask["tools"] = json!([{"name":"Probe","description":"A test tool","parameters":{"type":"object"}}]);
                    if disabled {
                        ask["toolChoice"] = json!("none");
                    }
                },
            );
            assert_eq!(result["status"], "ok", "{result}");
            let body: Value = serde_json::from_str(&bodies.lock().unwrap()[0]).unwrap();
            let tools = body["tools"].as_array().map(Vec::len).unwrap_or(0);
            assert_eq!(
                tools,
                if disabled {
                    0
                } else if name == responses_model::NAME {
                    3
                } else {
                    1
                },
                "{name}: {body}"
            );
            if name == responses_model::NAME {
                assert!(body["prompt_cache_key"].is_string());
            }
        }
    }
}

#[test]
fn presentation_reaches_fragments_and_results_without_changing_material_or_accounting() {
    ensure_key();
    for mode in ["deferred", "hidden"] {
        for candidate in transport_candidates() {
            let name = candidate.manifest.name.clone();
            let mut stream = String::new();
            if name == responses_model::NAME {
                stream.push_str(
                    "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n",
                );
            }
            stream.push_str(happy_sse(&name));
            let (url, hits, bodies) = fake_api(vec![Canned::SseBytes(stream.into_bytes())]);
            let notes: Arc<Mutex<Vec<Value>>> = Arc::default();
            let output = Arc::clone(&notes);
            let result = run_call_prepared(
                candidate,
                &url,
                None,
                KernelOptions::default(),
                |kernel, ask| {
                    ask["presentation"] = json!(mode);
                    ask["system"] = json!("ORIGINAL SYSTEM RULES");
                    ask["tools"] = json!([]);
                    let parts = ask["input"]["parts"].as_array_mut().unwrap();
                    parts.push(json!({"inline":{"role":"user","content":"CHECK ACTUAL EVIDENCE"}}));
                    let hash = fingerprint(parts);
                    ask["input"]["fingerprint"] = json!(hash);
                    kernel.set_notice_handler(move |_, notice| {
                        output.lock().unwrap().push(notice.clone())
                    });
                },
            );
            assert_eq!(result["status"], "ok", "{name}: {result}");
            assert_eq!(result["text"], "ok");
            assert_eq!(result["presentation"], mode);
            assert!(result.get("purpose").is_none());
            assert_eq!(hits.load(Ordering::SeqCst), 1);
            let notes = notes.lock().unwrap();
            let chunks: Vec<_> = notes.iter().filter(|p| p.get("chunk").is_some()).collect();
            assert!(!chunks.is_empty(), "{name} must actually stream");
            assert!(chunks
                .iter()
                .all(|p| p["presentation"] == mode && p.get("purpose").is_none()));
            let bodies = bodies.lock().unwrap();
            let body: Value = serde_json::from_str(&bodies[0]).unwrap();
            assert!(body.to_string().contains("ORIGINAL SYSTEM RULES"), "{body}");
            assert!(body.to_string().contains("CHECK ACTUAL EVIDENCE"), "{body}");
            assert!(
                body.get("presentation").is_none(),
                "display hints are not provider parameters"
            );
            if name == responses_model::NAME {
                assert!(
                    body["prompt_cache_key"].is_string(),
                    "private work remains main work"
                );
            }
        }
    }
}

#[test]
fn presentation_survives_preflight_errors_provider_errors_and_cancellation() {
    ensure_key();
    for mode in ["deferred", "hidden"] {
        for candidate in transport_candidates() {
            let result = run_call_prepared(
                candidate,
                "http://127.0.0.1:1",
                None,
                KernelOptions::default(),
                |_, ask| {
                    ask["presentation"] = json!(mode);
                    ask["input"]["fingerprint"] = json!("invalid");
                },
            );
            assert_eq!(result["status"], "error", "{result}");
            assert_eq!(
                result["presentation"], mode,
                "early errors must not leak private output"
            );
        }
        for candidate in transport_candidates() {
            let (url, hits, _) = fake_api(vec![Canned::Status(400)]);
            let result =
                run_call_prepared(candidate, &url, None, KernelOptions::default(), |_, ask| {
                    ask["presentation"] = json!(mode);
                });
            assert_eq!(result["status"], "error");
            assert_eq!(result["presentation"], mode);
            assert_eq!(hits.load(Ordering::SeqCst), 1);
        }
    }
    for candidate in transport_candidates() {
        let (sent, received) = mpsc::channel();
        let (url, _, _) = fake_api(vec![Canned::Hang(sent)]);
        let result = run_call_prepared(
            candidate,
            &url,
            Some(received),
            KernelOptions::default(),
            |_, ask| {
                ask["presentation"] = json!("hidden");
            },
        );
        assert_eq!(result["status"], "cancelled");
        assert_eq!(result["presentation"], "hidden");
    }
}
