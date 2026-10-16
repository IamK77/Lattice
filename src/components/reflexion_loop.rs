//! An optional evidence-led execution, verification and repair workflow.
//! Execution/lifecycle behavior is shared with the default ReAct component.

use serde_json::{json, Value};

use super::agent_loop::AgentLoop;
use crate::{Component, ComponentManifest, Ctx, EventEnvelope, EventTypeDecl, PortDecl};

#[path = "reflexion_loop/policy.rs"]
mod policy;
pub(super) use policy::{Outcome, Policy};

pub const NAME: &str = "reflexion-loop";
pub const DECISION: &str = "loop.reflexion.decided";

pub fn manifest() -> ComponentManifest {
    let mut manifest = super::agent_loop::manifest(NAME);
    manifest
        .outputs
        .push(PortDecl::new("decision", &[DECISION]));
    manifest.events.push(
        EventTypeDecl::decision(DECISION, "The Reflexion workflow chooses its next phase")
            .with_schema(json!({"type":"object", "required":["action","state"],
                "properties":{"action":{"type":"string"},"state":{"type":"object"}}})),
    );
    manifest
}

/// Validate before constructing an assembly. Other hosts also get an explicit
/// first-input error from the component, never a silently substituted budget.
pub fn validate_config(config: Option<&Value>) -> Result<(), String> {
    policy::Limits::parse(config).map(|_| ())
}

pub struct ReflexionLoop(AgentLoop);

impl ReflexionLoop {
    pub fn from_config(config: Option<&Value>) -> Self {
        Self(AgentLoop::with_reflexion(config))
    }
}

impl Component for ReflexionLoop {
    fn handle(&mut self, port: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        self.0.handle(port, event, ctx);
    }

    fn restore(&mut self, ctx: &mut Ctx) {
        self.0.restore(ctx);
    }
}
