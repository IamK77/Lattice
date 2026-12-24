//! Official minimal components. These exist to prove the wiring: the heartbeat
//! milestone runs a full user → model → tool → output loop through them,
//! deterministically, as the CI regression for the whole kernel.

pub use lattice_core::unstable::components::{
    agent_loop, anthropic_model, context_gate, effects_policy, interactions_model,
    interactions_wire, media_document, minimal_loop, model_common, model_compat, openai_model,
    responses_media, responses_model, responses_wire, scripted_model,
};

mod branch;
pub mod browser_driver;
pub mod browser_tools;
mod child_env;
pub mod code_tools;
pub mod desktop_cua;
pub mod desktop_driver;
pub mod desktop_scope;
pub mod desktop_tools;
pub mod environment;
pub mod expert_definitions;
pub mod expert_ui;
pub mod file_change;
pub mod file_undo;
pub mod fs_tools;
pub mod fs_watch;
pub mod interface_permissions;
pub(crate) mod interruption;
pub mod mcp;
pub mod mcp_server;
pub mod net_tools;
pub mod operation_policy;
mod own_settings;
mod place;
pub mod project_rules;
pub mod search_tools;
mod settings;
pub mod shell_tools;
pub mod silent_ui;
pub mod skill_library;
pub mod subagent;
mod subscription_history;
pub mod timer_tools;
mod tool_artifacts;
pub mod tool_catalog;
pub mod trust_policy;
pub mod web_search;
mod web_text;
pub mod workshop_sink;
