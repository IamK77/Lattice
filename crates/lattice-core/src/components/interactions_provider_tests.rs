use super::*;
use crate::components::model_test_server;

const HOST: &str = "generativelanguage.googleapis.com";

fn sse(events: &[Value]) -> String {
    let mut body = String::new();
    for value in events {
        body.push_str(&format!(
            "event: {}\ndata: {value}\n\n",
            value["event_type"].as_str().unwrap()
        ));
    }
    body.push_str("event: done\ndata: [DONE]\n\n");
    body
}

fn tool_turn() -> String {
    sse(&[
        json!({"event_type":"interaction.created","interaction":{"id":"i1","status":"in_progress"}}),
        json!({"event_type":"interaction.status_update","interaction_id":"i1","status":"in_progress"}),
        json!({"event_type":"step.start","index":0,"step":{"type":"thought","signature":""}}),
        json!({"event_type":"step.delta","index":0,"delta":{"type":"thought_summary","content":{"type":"text","text":"original "}}}),
        json!({"event_type":"step.delta","index":0,"delta":{"type":"thought_summary","content":{"type":"text","text":"thought"}}}),
        json!({"event_type":"step.delta","index":0,"delta":{"type":"thought_signature","signature":"SYNTHETIC_SIGNATURE"}}),
        json!({"event_type":"step.stop","index":0}),
        json!({"event_type":"step.start","index":1,"step":{"type":"function_call","id":"call_synthetic","name":"Inspect","arguments":{}}}),
        json!({"event_type":"step.delta","index":1,"delta":{"type":"arguments_delta","arguments":"{\"value\""}}),
        json!({"event_type":"step.delta","index":1,"delta":{"type":"arguments_delta","arguments":":1}"}}),
        json!({"event_type":"step.stop","index":1}),
        json!({"event_type":"interaction.completed","interaction":{"id":"i1","status":"requires_action",
            "usage":{"total_input_tokens":20,"total_output_tokens":3}}}),
    ])
}

fn text_turn() -> String {
    sse(&[
        json!({"event_type":"interaction.created","interaction":{"id":"i2","status":"in_progress"}}),
        json!({"event_type":"step.start","index":0,"step":{"type":"model_output"}}),
        json!({"event_type":"step.delta","index":0,"delta":{"type":"text","text":"o"}}),
        json!({"event_type":"step.delta","index":0,"delta":{"type":"text","text":"k"}}),
        json!({"event_type":"step.stop","index":0}),
        json!({"event_type":"interaction.completed","interaction":{"id":"i2","status":"completed"}}),
    ])
}

fn exchange(thinking: Value) -> Vec<(String, Value)> {
    exchange_with(thinking, Value::Null)
}

fn exchange_with(thinking: Value, effort: Value) -> Vec<(String, Value)> {
    model_test_server::round_trip(
        manifest(),
        move |address| {
            let config = json!({"baseUrl":format!("http://{HOST}:{}/v1beta", address.port()),
                "model":"synthetic", "thinking":thinking, "effort":effort});
            let mut model = InteractionsModel::from_config(Some(&config));
            model.key = Some("SYNTHETIC_KEY".into());
            model.client = model_test_server::client(HOST, address);
            Box::new(model)
        },
        tool_turn(),
        text_turn(),
    )
}

#[test]
fn stateless_http_round_trip_resends_signed_thoughts_and_matches_results_to_calls() {
    let requests = exchange(json!("high"));
    for (headers, body) in &requests {
        assert!(headers.starts_with("post /v1beta/interactions http/1.1\r\n"));
        assert!(headers.contains("x-goog-api-key: synthetic_key\r\n"));
        assert!(!headers.contains("authorization:"));
        assert_eq!(body["store"], false);
        assert_eq!(body["stream"], true);
        assert!(body.get("previous_interaction_id").is_none());
        assert_eq!(body["model"], "synthetic");
        assert_eq!(body["system_instruction"], "Synthetic test only.");
        assert_eq!(body["generation_config"]["thinking_level"], "high");
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["name"], "Inspect");
    }
    assert_eq!(
        requests[0].1["input"],
        json!([{"type":"user_input","content":[{"type":"text","text":"inspect it"}]}])
    );
    let input = requests[1].1["input"].as_array().unwrap();
    assert_eq!(input.len(), 4, "{input:?}");
    assert_eq!(input[0]["type"], "user_input");
    assert_eq!(
        input[1],
        json!({"type":"thought","signature":"SYNTHETIC_SIGNATURE",
            "summary":[{"type":"text","text":"original thought"}]}),
        "the signed thought must return exactly as streamed"
    );
    assert_eq!(
        input[2],
        json!({"type":"function_call","id":"call_synthetic","name":"Inspect","arguments":{"value":1}})
    );
    assert_eq!(input[3]["type"], "function_result");
    assert_eq!(input[3]["call_id"], "call_synthetic");
    assert_eq!(input[3]["name"], "Inspect");
    assert!(input[3]["result"][0]["text"]
        .as_str()
        .unwrap()
        .contains("synthetic result"));
}

#[test]
fn thinking_maps_to_documented_levels_and_off_is_left_to_the_service() {
    let requests = exchange(json!("max"));
    assert_eq!(
        requests[0].1["generation_config"]["thinking_level"], "xhigh",
        "max is not a documented level; the nearest one is sent"
    );
    let requests = exchange(json!(false));
    assert!(requests[0].1["generation_config"]
        .get("thinking_level")
        .is_none());
    let requests = exchange_with(json!(false), json!(["low", "high"]));
    assert_eq!(
        requests[0].1["generation_config"]["thinking_level"], "low",
        "off falls to the lowest level the model declares"
    );
}

#[test]
fn unanswered_native_calls_are_left_out_and_screenshots_ride_with_their_result() {
    use crate::contracts::core_events::core_event_decls;
    use crate::kernel::log::EventLog;
    let directory = tempfile::tempdir().unwrap();
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, 1, 1);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&[255, 0, 0])
            .unwrap();
    }
    let shot = crate::contracts::document::store_bytes(directory.path(), &png, "png").unwrap();
    let mut log = EventLog::in_memory(core_event_decls(), "main");
    let asked = log
        .append(
            EventDraft::new(ce::USER_MESSAGE, &[], json!({"text":"look"})),
            "ui",
        )
        .unwrap();
    let steps = json!([
        {"type":"thought","signature":"S"},
        {"type":"function_call","id":"answered","name":"Screenshot","arguments":{}},
        {"type":"function_call","id":"hanging","name":"Install","arguments":{}}
    ]);
    let reply = log
        .append(
            EventDraft::new(
                ce::MODEL_CALL_COMPLETED,
                &[],
                json!({"status":"ok","text":"","toolCalls":[
                    {"id":"answered","tool":"Screenshot","arguments":{}},
                    {"id":"hanging","tool":"Install","arguments":{}}],
                    "reasoning":[{"kind":"hidden","opaque":{"interactions":steps[0]}}],
                    "interactionsSteps":steps}),
            ),
            "model",
        )
        .unwrap();
    let result =
        json!({"latticeImages":[{"file":shot.file,"bytes":shot.bytes,"mediaType":"image/png"}]});
    let outcome = log
        .append(
            EventDraft::new(
                ce::TOOL_EXEC_COMPLETED,
                &[&reply.id],
                json!({"call":"answered","status":"ok","result":result}),
            ),
            "tools",
        )
        .unwrap();
    let input = materialize(
        &[
            json!({"event":asked.id}),
            json!({"event":reply.id}),
            json!({"event":outcome.id}),
        ],
        &log.reader(),
        Some(&directory.path().into()),
    )
    .unwrap();
    let kinds: Vec<_> = input.iter().map(|step| step["type"].clone()).collect();
    assert_eq!(
        kinds,
        vec!["user_input", "thought", "function_call", "function_result"]
    );
    assert_eq!(input[2]["id"], "answered");
    assert_eq!(input[3]["call_id"], "answered");
    use base64::Engine;
    assert_eq!(
        input[3]["result"][1],
        json!({"type":"image","mime_type":"image/png",
            "data":base64::engine::general_purpose::STANDARD.encode(&png)})
    );
}
