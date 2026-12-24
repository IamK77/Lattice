//! The context engine, the agent loop, the model adapters and the effects gate.

pub mod agent_loop;
pub mod anthropic_model;
pub mod call_purpose;
pub mod context_gate;
pub mod effects_policy;
pub mod interactions_model;
pub mod interactions_wire;
pub mod media_document;
pub mod minimal_loop;
pub mod model_common;
pub mod model_compat;
pub mod model_http;
#[cfg(test)]
mod model_test_server;
pub mod openai_model;
pub mod responses_media;
pub mod responses_model;
pub mod responses_wire;
pub mod scripted_model;
mod tool_choice;
