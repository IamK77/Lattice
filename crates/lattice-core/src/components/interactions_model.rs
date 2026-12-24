//! Google Interactions API transport; the neutral model-adapter ports stay
//! unchanged. Stateless by design: every request carries the full history.
use crate::components::model_compat::HeedsNone;
use crate::components::tool_choice::{Kept, ToolChoice};
use crate::components::{interactions_wire, model_common, openai_model};
use crate::contracts::component::ComponentManifest;
use crate::contracts::core_events as ce;
use crate::{Component, Ctx, EventDraft, EventEnvelope};
use futures_util::StreamExt;
use serde_json::{json, Value};

pub const NAME: &str = "interactions-model";

pub fn manifest() -> ComponentManifest {
    let mut manifest = openai_model::manifest();
    manifest.name = NAME.into();
    manifest.entry = format!("builtin:{NAME}");
    manifest
}

/// Ledger pointers → Interactions input steps.
pub fn materialize(
    parts: &[Value],
    log: &crate::kernel::log::LogReader,
    docs: Option<&crate::contracts::document::Shelves>,
) -> Result<Vec<Value>, String> {
    let messages = openai_model::materialize_with_reasoning(parts, log, docs, true)?;
    let mut steps = interactions_wire::input_steps(&messages)?;
    // Tool screenshots are stored beside the ledger; send their verified
    // pixels with the result, as the other dialects do.
    for step in &mut steps {
        if step["type"] != "function_result" {
            continue;
        }
        let Some(result) = step["result"][0]["text"]
            .as_str()
            .and_then(|text| serde_json::from_str::<Value>(text).ok())
        else {
            continue;
        };
        for data in super::media_document::tool_pngs(&result, docs)? {
            step["result"]
                .as_array_mut()
                .expect("encoded results are arrays")
                .push(json!({"type":"image","mime_type":"image/png","data":data}));
        }
    }
    Ok(steps)
}

pub struct InteractionsModel {
    config: Value,
    tool_choice: ToolChoice,
    key: Option<String>,
    client: reqwest::Client,
    runtime: tokio::runtime::Runtime,
}

impl InteractionsModel {
    pub fn from_config(config: Option<&Value>) -> Self {
        let config = config.cloned().unwrap_or_else(|| json!({}));
        let key = config["apiKeyEnv"]
            .as_str()
            .and_then(|name| std::env::var(name).ok());
        Self {
            config,
            tool_choice: ToolChoice::default(),
            key,
            client: super::model_http::client(),
            runtime: tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("adapter runtime builds"),
        }
    }

    /// The request, and how it keeps the model from calling tools.
    fn body(&self, event: &EventEnvelope, ctx: &Ctx) -> Result<(Value, Kept), String> {
        let parts = event.payload["input"]["parts"]
            .as_array()
            .ok_or("missing input parts")?;
        model_common::verify_fingerprint(parts, event.payload["input"]["fingerprint"].as_str())?;
        let documents = ctx.log().shelves();
        let input = materialize(parts, ctx.log(), documents.as_ref())?;
        let mut tools = ctx.document(&event.payload["tools"])?;
        // Only Google speaks this format, and documents the word.
        let kept = self.tool_choice.apply(event, &mut tools, HeedsNone::Yes);
        let mut body = interactions_wire::request(
            self.config["model"].as_str().ok_or("missing model")?,
            input,
            tools.as_array().map(Vec::as_slice).unwrap_or(&[]),
            self.config["maxTokens"].as_u64().unwrap_or(4096),
        );
        if kept.by_word() {
            body["generation_config"]["tool_choice"] = json!("none");
        }
        let system = ctx.document(&event.payload["system"])?;
        if let Some(system) = system.as_str().or(self.config["system"].as_str()) {
            body["system_instruction"] = json!(system);
        }
        let fallback = model_common::thinking_from_config(self.config.get("thinking"));
        let thinking = model_common::thinking_for_call(&event.payload, fallback.as_ref());
        let rungs = self.config["effort"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|value| value.as_str().map(str::to_owned))
            .collect::<Vec<_>>();
        if let Some(level) = thinking_level(thinking.as_ref(), &rungs, event, ctx) {
            body["generation_config"]["thinking_level"] = json!(level);
        }
        Ok((body, kept))
    }
}

/// The documented `thinking_level` has no "off". Asking for none uses the
/// model's lowest DECLARED level, which it is known to accept; with nothing
/// declared it is left to the service default. Either way it is reported.
fn thinking_level(
    thinking: Option<&model_common::Thinking>,
    rungs: &[String],
    event: &EventEnvelope,
    ctx: &Ctx,
) -> Option<String> {
    let documented: Vec<String> = interactions_wire::THINKING_LEVELS
        .iter()
        .map(|level| level.to_string())
        .collect();
    match thinking? {
        model_common::Thinking::Off => {
            let lowest = model_common::place(model_common::Effort::Minimal, rungs);
            ctx.notify(model_common::stream_notice(event, json!({"note": match lowest {
                Some(level) => format!("Interactions cannot disable thinking; using this model's lowest level ({level})"),
                None => "Interactions cannot disable thinking; using the service default (thinking may remain enabled)".to_string(),
            }})));
            lowest.map(str::to_owned)
        }
        // Declared words this ruler cannot place fall back to the documented
        // levels rather than silently sending nothing.
        model_common::Thinking::Rung(rung) => model_common::place(*rung, rungs)
            .or_else(|| model_common::place(*rung, &documented))
            .map(str::to_owned),
        model_common::Thinking::Raw(word) => Some(word.clone()),
    }
}

fn failure(code: &str, message: &str, blame: &str, retryable: bool) -> Value {
    json!({"status":"error", "error": model_common::error_info(code,message,blame,retryable,retryable)})
}

impl Component for InteractionsModel {
    fn handle(&mut self, port: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        if port != "request" {
            return;
        }
        let body = self.body(event, ctx);
        let kept = body.as_ref().map_or(Kept::Free, |(_, kept)| *kept);
        let result = match (body, self.key.as_deref(), self.config["baseUrl"].as_str()) {
            (Err(problem), _, _) => failure("material.invalid", &problem, "request", false),
            (_, None, _) => failure(
                "config.missing_api_key",
                "missing API key environment variable",
                "environment",
                false,
            ),
            (_, _, None) => failure(
                "config.missing_base_url",
                "missing Interactions base URL",
                "environment",
                false,
            ),
            (Ok((body, _)), Some(key), Some(base)) => {
                let token = ctx.cancellation();
                self.runtime.block_on(async {
                    let tell = |words| ctx.notify(model_common::retry_notice(event, words));
                    let work = async {
                        let request = self
                            .client
                            .post(format!("{}/interactions", base.trim_end_matches('/')))
                            .header("x-goog-api-key", key)
                            .json(&body);
                        let request = match request.build() {
                            Ok(request) => request,
                            Err(problem) => {
                                return failure(
                                    "transport.failed",
                                    &model_common::full_cause(&problem),
                                    "environment",
                                    false,
                                )
                            }
                        };
                        let response =
                            match super::model_http::send(&self.client, request, &token, &tell)
                                .await
                            {
                                Ok(response) => response,
                                Err(super::model_http::SendError::Cancelled) => {
                                    return json!({"status":"cancelled"})
                                }
                                Err(problem) => {
                                    return failure(
                                        "transport.failed",
                                        &model_common::full_cause(&problem),
                                        "environment",
                                        problem.retryable(),
                                    )
                                }
                            };
                        if !response.status().is_success() {
                            let status = response.status().as_u16();
                            let text = response.text().await.unwrap_or_default();
                            return failure(
                                "provider.bad_response",
                                &format!("HTTP {status}: {text}"),
                                "provider",
                                status == 429 || status >= 500,
                            );
                        }
                        let mut parser = model_common::SseParser::default();
                        let mut steps = interactions_wire::StepAssembler::default();
                        let mut stream = response.bytes_stream();
                        while let Some(bytes) = stream.next().await {
                            let bytes = match bytes {
                                Ok(bytes) => bytes,
                                Err(problem) => {
                                    return failure(
                                        "transport.interrupted",
                                        &model_common::full_cause(&problem),
                                        "environment",
                                        true,
                                    )
                                }
                            };
                            for value in parser.push(&bytes) {
                                let value = match value {
                                    Ok(value) => value,
                                    Err(error) => return error.failure(),
                                };
                                match value["event_type"].as_str() {
                                    Some("interaction.completed") => {
                                        let interaction = &value["interaction"];
                                        let usage = interaction.get("usage");
                                        if let Some(usage) = usage.filter(|u| u.is_object()) {
                                            ctx.notify(model_common::stream_notice(
                                                event,
                                                json!({"usage":usage}),
                                            ));
                                        }
                                        // Only streamed steps count: they passed the
                                        // start/stop checks that keep unfinished
                                        // calls from executing.
                                        let assembled = std::mem::take(&mut steps).finish();
                                        let status =
                                            interaction["status"].as_str().unwrap_or_default();
                                        if matches!(status, "failed" | "cancelled") {
                                            return failure(
                                                "provider.failed",
                                                &interaction.to_string(),
                                                "provider",
                                                false,
                                            );
                                        }
                                        return assembled
                                            .and_then(|steps| {
                                                interactions_wire::completed(status, &steps, usage)
                                            })
                                            .unwrap_or_else(|problem| {
                                                failure(
                                                    "provider.invalid_output",
                                                    &problem,
                                                    "provider",
                                                    false,
                                                )
                                            });
                                    }
                                    Some("error") => {
                                        return failure(
                                            "provider.failed",
                                            &value.to_string(),
                                            "provider",
                                            false,
                                        )
                                    }
                                    _ => match steps.push(&value) {
                                        Ok(Some(chunk)) if !chunk.is_empty() => {
                                            ctx.notify(model_common::stream_notice(
                                                event,
                                                json!({"chunk":chunk}),
                                            ));
                                        }
                                        Ok(_) => {}
                                        Err(problem) => {
                                            return failure(
                                                "provider.invalid_stream",
                                                &problem,
                                                "provider",
                                                false,
                                            )
                                        }
                                    },
                                }
                            }
                        }
                        if let Err(error) = parser.finish() {
                            return error.failure();
                        }
                        failure(
                            "transport.incomplete",
                            "stream ended before a terminal interaction",
                            "provider",
                            true,
                        )
                    };
                    tokio::select! {
                        _ = token.cancelled() => json!({"status":"cancelled"}),
                        result = work => result,
                    }
                })
            }
        };
        let mut result = result;
        if self.tool_choice.ask_again(kept, &mut result, event, ctx) {
            return self.handle(port, event, ctx);
        }
        if let Some(purpose) = event.payload.get("purpose") {
            result["purpose"] = purpose.clone();
        }
        ctx.emit(
            "result",
            EventDraft::new(ce::MODEL_CALL_COMPLETED, &[&event.id], result),
        );
    }
}

#[cfg(test)]
#[path = "interactions_provider_tests.rs"]
mod provider_tests;
