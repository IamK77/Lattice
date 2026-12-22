use super::*;

fn event(kind: &str, body: Value) -> Value {
    let mut value = body;
    value["event_type"] = json!(kind);
    value
}

fn fold(events: &[Value]) -> Result<Vec<Value>, String> {
    let mut assembler = StepAssembler::default();
    for value in events {
        assembler.push(value)?;
    }
    assembler.finish()
}

#[test]
fn stream_folds_thought_text_and_streamed_arguments_into_whole_steps() {
    let mut assembler = StepAssembler::default();
    let events = [
        event(
            "interaction.created",
            json!({"interaction":{"id":"i","status":"in_progress"}}),
        ),
        event(
            "step.start",
            json!({"index":0,"step":{"type":"thought","signature":""}}),
        ),
        event(
            "step.delta",
            json!({"index":0,"delta":{"type":"thought_summary","content":{"type":"text","text":"first "}}}),
        ),
        event(
            "step.delta",
            json!({"index":0,"delta":{"type":"thought_summary","content":{"type":"text","text":"idea"}}}),
        ),
        event(
            "step.delta",
            json!({"index":0,"delta":{"type":"thought_signature","signature":"SIG"}}),
        ),
        event("step.stop", json!({"index":0})),
        event(
            "step.start",
            json!({"index":1,"step":{"type":"model_output"}}),
        ),
        event(
            "step.delta",
            json!({"index":1,"delta":{"type":"text","text":"he"}}),
        ),
        event(
            "step.delta",
            json!({"index":1,"delta":{"type":"text","text":"llo"}}),
        ),
        event("step.stop", json!({"index":1})),
        event(
            "step.start",
            json!({"index":2,"step":{"type":"function_call","id":"c1","name":"Read","arguments":{}}}),
        ),
        event(
            "step.delta",
            json!({"index":2,"delta":{"type":"arguments_delta","arguments":"{\"path\":"}}),
        ),
        event(
            "step.delta",
            json!({"index":2,"delta":{"type":"arguments_delta","arguments":"\"x\"}"}}),
        ),
        event("step.stop", json!({"index":2})),
    ];
    let mut shown = String::new();
    for value in &events {
        if let Some(chunk) = assembler.push(value).unwrap() {
            shown.push_str(&chunk);
        }
    }
    assert_eq!(shown, "hello");
    let steps = assembler.finish().unwrap();
    assert_eq!(
        json!(steps),
        json!([
            {"type":"thought","signature":"SIG","summary":[{"type":"text","text":"first idea"}]},
            {"type":"model_output","content":[{"type":"text","text":"hello"}]},
            {"type":"function_call","id":"c1","name":"Read","arguments":{"path":"x"}}
        ])
    );
    let result = completed(
        "requires_action",
        &steps,
        Some(&json!({"total_input_tokens":5})),
    )
    .unwrap();
    assert_eq!(result["text"], "hello");
    assert_eq!(result["stopReason"], "tool_calls");
    assert_eq!(
        result["toolCalls"],
        json!([{"id":"c1","tool":"Read","arguments":{"path":"x"}}])
    );
    assert_eq!(result["reasoning"][0]["text"], "first idea");
    assert_eq!(result["reasoning"][0]["opaque"]["interactions"], steps[0]);
    assert_eq!(result["interactionsSteps"], json!(steps));
    assert_eq!(result["usage"]["total_input_tokens"], 5);
}

#[test]
fn truncated_streamed_arguments_never_become_an_executable_call() {
    let steps = fold(&[
        event(
            "step.start",
            json!({"index":0,"step":{"type":"function_call","id":"c","name":"Run","arguments":{}}}),
        ),
        event(
            "step.delta",
            json!({"index":0,"delta":{"type":"arguments_delta","arguments":"{\"cmd\":"}}),
        ),
        event("step.stop", json!({"index":0})),
    ])
    .unwrap();
    assert!(completed("requires_action", &steps, None).is_err());
}

#[test]
fn a_call_that_never_stopped_is_not_complete() {
    let unfinished = fold(&[
        event(
            "step.start",
            json!({"index":0,"step":{"type":"function_call","id":"c","name":"Run","arguments":{}}}),
        ),
        event(
            "step.delta",
            json!({"index":0,"delta":{"type":"arguments_delta","arguments":"{}"}}),
        ),
    ]);
    assert!(unfinished.is_err());
}

#[test]
fn calls_in_a_truncated_interaction_are_refused_but_truncated_text_is_a_length_stop() {
    let call = json!({"type":"function_call","id":"c","name":"Run","arguments":{}});
    assert!(completed("incomplete", std::slice::from_ref(&call), None).is_err());
    let text = json!({"type":"model_output","content":[{"type":"text","text":"partial"}]});
    let result = completed("incomplete", &[text], None).unwrap();
    assert_eq!(result["stopReason"], "length");
    assert_eq!(result["text"], "partial");
    assert_eq!(
        completed("completed", &[call], None).unwrap()["stopReason"],
        "tool_calls"
    );
}

#[test]
fn non_success_statuses_and_unrequested_steps_are_not_results() {
    for status in [
        "failed",
        "cancelled",
        "in_progress",
        "requires_continuation",
        "",
    ] {
        assert!(completed(status, &[], None).is_err(), "{status}");
    }
    let hosted = json!({"type":"google_search_call","id":"g","signature":"s"});
    assert!(completed("completed", &[hosted], None).is_err());
    let image = json!({"type":"model_output","content":[{"type":"image","data":"eA==","mime_type":"image/png"}]});
    assert!(completed("completed", &[image], None).is_err());
    let nameless = json!({"type":"function_call","id":"","name":"Run","arguments":{}});
    assert!(completed("completed", &[nameless], None).is_err());
    let array = json!({"type":"function_call","id":"c","name":"Run","arguments":[]});
    assert!(completed("completed", &[array], None).is_err());
}

#[test]
fn signature_only_thought_is_hidden_but_still_carried() {
    let thought = json!({"type":"thought","signature":"SIG"});
    let result = completed("completed", std::slice::from_ref(&thought), None).unwrap();
    assert_eq!(
        result["reasoning"],
        json!([{"kind":"hidden","opaque":{"interactions":thought}}])
    );
}

#[test]
fn malformed_streams_are_rejected_without_unbounded_allocation() {
    assert!(fold(&[event(
        "step.delta",
        json!({"index":0,"delta":{"type":"text","text":"x"}})
    )])
    .is_err());
    assert!(fold(&[event("step.stop", json!({"index":0}))]).is_err());
    assert!(fold(&[event("step.start", json!({"index":0}))]).is_err());
    assert!(fold(&[event("step.start", json!({"step":{"type":"model_output"}}))]).is_err());
    // A far index costs one entry, not a gap; only the step count is capped.
    assert_eq!(
        fold(&[
            event(
                "step.start",
                json!({"index":u64::MAX,"step":{"type":"model_output"}})
            ),
            event("step.stop", json!({"index":u64::MAX})),
        ])
        .unwrap()
        .len(),
        1
    );
    let sparse: Vec<Value> = (0..=MAX_STEPS as u64)
        .map(|n| {
            event(
                "step.start",
                json!({"index":n * 1_000_000,"step":{"type":"model_output"}}),
            )
        })
        .collect();
    assert_eq!(
        fold(&sparse).unwrap_err(),
        "too many steps in one interaction"
    );
}

#[test]
fn native_steps_return_verbatim_and_results_match_their_call() {
    let native = json!([
        {"type":"thought","signature":"SIG","summary":[{"type":"text","text":"t"}]},
        {"type":"function_call","id":"c1","name":"Read","arguments":{"path":"x"}}
    ]);
    let input = input_steps(&[
        json!({"role":"user","content":"read x"}),
        json!({"role":"assistant","content":"","_reasoning":[{"kind":"text","text":"t"}],
            "tool_calls":[{"id":"c1","function":{"name":"Read","arguments":"{\"path\":\"x\"}"}}],
            "_interactions_steps":native}),
        json!({"role":"tool","tool_call_id":"c1","content":"file text"}),
    ])
    .unwrap();
    assert_eq!(
        json!(input),
        json!([
            {"type":"user_input","content":[{"type":"text","text":"read x"}]},
            native[0], native[1],
            {"type":"function_result","call_id":"c1","name":"Read","result":[{"type":"text","text":"file text"}]}
        ])
    );
}

#[test]
fn history_from_another_dialect_drops_unsigned_reasoning_and_keeps_calls() {
    let input = input_steps(&[
        json!({"role":"assistant","content":"looking",
            "_reasoning":[{"kind":"text","text":"plain","opaque":{"responses":{"type":"reasoning"}}},
                          {"kind":"text","text":"signed","opaque":{"interactions":{"type":"thought","signature":"S"}}}],
            "tool_calls":[{"id":"c","function":{"name":"Run","arguments":"{\"n\":1}"}}]}),
        json!({"role":"tool","tool_call_id":"c","content":"done"}),
    ])
    .unwrap();
    assert_eq!(
        json!(input),
        json!([
            {"type":"thought","signature":"S"},
            {"type":"model_output","content":[{"type":"text","text":"looking"}]},
            {"type":"function_call","id":"c","name":"Run","arguments":{"n":1}},
            {"type":"function_result","call_id":"c","name":"Run","result":[{"type":"text","text":"done"}]}
        ])
    );
}

#[test]
fn user_images_become_inline_image_content() {
    let input = input_steps(&[json!({"role":"user","content":[
        {"type":"image_url","image_url":{"url":"data:image/png;base64,eA=="}},
        {"type":"text","text":"what is this"}]})])
    .unwrap();
    assert_eq!(
        input[0]["content"],
        json!([{"type":"image","mime_type":"image/png","data":"eA=="},
               {"type":"text","text":"what is this"}])
    );
    assert!(input_steps(&[json!({"role":"user","content":[
        {"type":"image_url","image_url":{"url":"https://example.invalid/a.png"}}]})])
    .is_err());
    assert!(input_steps(&[json!({"role":"system","content":"x"})]).is_err());
}

#[test]
fn request_is_stateless_streamed_and_strips_local_tool_fields() {
    let body = request(
        "model",
        vec![],
        &[
            json!({"name":"Read","description":"d","parameters":{"type":"object"},"effects":{"reads":["*"]}}),
        ],
        100,
    );
    assert_eq!(body["store"], false);
    assert_eq!(body["stream"], true);
    assert!(body.get("previous_interaction_id").is_none());
    assert_eq!(body["generation_config"]["max_output_tokens"], 100);
    assert_eq!(
        body["tools"],
        json!([{"type":"function","name":"Read","description":"d","parameters":{"type":"object"}}])
    );
    assert!(request("model", vec![], &[], 1).get("tools").is_none());
}

#[test]
fn a_reused_index_or_late_delta_cannot_borrow_an_earlier_stop() {
    let call =
        json!({"index":0,"step":{"type":"function_call","id":"c","name":"Run","arguments":{}}});
    let stop = event("step.stop", json!({"index":0}));
    assert!(fold(&[
        event("step.start", call.clone()),
        stop.clone(),
        event("step.start", call.clone())
    ])
    .is_err());
    assert!(fold(&[
        event("step.start", call.clone()),
        stop.clone(),
        event(
            "step.delta",
            json!({"index":0,"delta":{"type":"arguments_delta","arguments":"{}"}})
        ),
    ])
    .is_err());
    assert!(fold(&[event("step.start", call), stop.clone(), stop]).is_err());
}

#[test]
fn responses_compaction_in_history_names_its_dialect() {
    let problem =
        input_steps(&[json!({"_native_compaction":{"dialect":"responses"}})]).unwrap_err();
    assert!(problem.contains("originating dialect"), "{problem}");
}
