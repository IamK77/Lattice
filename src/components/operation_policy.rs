//! Flow-scoped operation authorization. Rules match complete argv elements,
//! never command substrings; shell decomposition is all-or-nothing.

mod gate;
mod rules;
mod shell;
mod store;

pub use gate::{manifest, OperationPolicy};
pub use rules::{CommandRule, Decision, GrantMatcher, Invocation, ToolRule};
pub use store::{read_grants, AuthorizationSources, FlowGrant, GrantState};

pub const NAME: &str = "operation-policy";
pub const INSTANCE: &str = "operations";
pub const AUTH_REQUESTED: &str = "operation.authorization_requested";
pub const DECISION: &str = "operation.authorization_decided";
pub const STATE: &str = "operation.authorization.state";
pub const CHANNEL: &str = "operation.authorization";
/// Told to an expert whose command nobody can decide about. It must not read
/// as if a person had said no.
pub(crate) const NOBODY_TO_ASK: &str =
    "Nobody can be asked here, so this did not run. Say so in your answer; do not try it another way.";
/// Scoped answers go to the operation service first, even when a custom
/// assembly retains a direct legacy UI-to-provider answer wire.
pub const ANSWER_CHANNEL: &str = "operation.authorization.answer";
