//! The default ReAct-style workflow and its stable component identity.

pub use super::agent_loop::{AgentLoop as MinimalLoop, WAITING};
use crate::ComponentManifest;

pub const NAME: &str = "minimal-loop";

pub fn manifest() -> ComponentManifest {
    super::agent_loop::manifest(NAME)
}
