//! The core of [Lattice](https://github.com/IamK77/Lattice): an append-only
//! event ledger, a kernel that records every event before it delivers it, and
//! the components an agent needs to run on them: an agent loop, a context gate,
//! model adapters, and an effects gate.
//!
//! What this crate exports at its root and in the modules listed below is
//! stable: within one minor version (0.1.x) it only grows, and a breaking
//! change comes with a new minor version and migration notes. [`unstable`]
//! carries no such promise, and neither do methods hidden from these docs.
//! They exist for the `lattice` product crate.
//!
//! [`KernelOptions`] and [`ComponentManifest`] gain fields over time, so build
//! them with `..Default::default()`.

mod background_aliases;
mod components;
pub mod conformance;
mod contracts;
mod derived_pages;
mod kernel;
mod ledgers;
mod memory;
mod profile;
mod shutdown;
mod startup;
mod timestamp;
mod usage;

pub use contracts::assembly::{parse_endpoint, AssemblyManifest, ComponentInstance, Wire};
pub use contracts::component::{
    deferred_dispatcher_decl, ComponentManifest, EffectSurface, PortDecl, RuntimeKind,
    WireSuggestion, DEFERRED_DISPATCHER,
};
pub use contracts::event::{EventDraft, EventEnvelope, EventTypeDecl, StreamRef, ENVELOPE_VERSION};
pub use contracts::profile::{check_claim, core_profiles, PortProfile};
pub use kernel::host::{
    Component, Ctx, Factory, ForeignReaders, Injector, Kernel, KernelError, KernelOptions,
    StopHandle, KERNEL_SOURCE,
};
pub use kernel::inspect::{inspect_assembly, InspectionIssue};
pub use kernel::log::{
    AuditViolation, BranchPoint, Checkpoint, EventLog, LogReader, Nearby, Redactor,
};
pub use kernel::stream_driver::{
    DriverEnd, DriverError, DriverEvent, StreamDriver, TurnEnd, TurnOutcome,
};
pub use tokio_util::sync::CancellationToken;

// Inside the crate these are used by their short names; outside, they are
// reached through `unstable`.
use contracts::document;
use kernel::compact::compact;

/// The event types of the core, and how a call ends.
pub mod core_events {
    pub use crate::contracts::core_events::{
        core_event_decls, ends_call, has_outcome, is_outcome, reasoning_text, COMPONENT_CRASHED,
        COMPONENT_INSTALLED, COMPONENT_REMOVED, COMPONENT_REPLACED, DEADLINE_EXCEEDED, ERROR,
        EXTERNAL_INPUT, INTERRUPTED, MODEL_CALL_COMPLETED, MODEL_CALL_STARTED, OUTPUT_REPLY,
        STREAM_OPENED, STREAM_RESUMED, TOOL_EXEC_COMPLETED, TOOL_EXEC_STARTED, TURN_COMPLETED,
        TURN_STARTED, USER_MESSAGE, WAKE,
    };
}

/// The context gate: budgets, compaction, and the system prompt.
pub mod context_gate {
    pub use crate::components::context_gate::{
        manifest, ContextGate, COMPACT_CHANNEL, CONDENSE_PURPOSE, DECISION, EFFORT_CHANNEL,
        MODEL_CHANNEL, NAME, SUMMARY,
    };
}

/// The agent loop. Its `finish` options choose how a turn ends.
pub mod minimal_loop {
    pub use crate::components::minimal_loop::{manifest, MinimalLoop, NAME, WAITING};
}

/// The gate that judges tool requests by the effects a tool declares.
pub mod effects_policy {
    pub use crate::components::effects_policy::{manifest, EffectsPolicy, DECISION, NAME};
}

/// The model adapter for OpenAI Chat Completions and compatible services.
pub mod openai_model {
    pub use crate::components::openai_model::{manifest, OpenAiModel, NAME};
}

/// The model adapter for Anthropic Messages and compatible services.
pub mod anthropic_model {
    pub use crate::components::anthropic_model::{manifest, AnthropicModel, NAME};
}

/// The model adapter for OpenAI Responses.
pub mod responses_model {
    pub use crate::components::responses_model::{manifest, ResponsesModel, NAME};
}

/// The model adapter for Google Interactions.
pub mod interactions_model {
    pub use crate::components::interactions_model::{manifest, InteractionsModel, NAME};
}

/// A model adapter that replays a script, for tests without a provider.
pub mod scripted_model {
    pub use crate::components::scripted_model::{manifest, ScriptedModel, NAME};
}

/// How a request names its material, for adapters written elsewhere.
pub mod model_common {
    pub use crate::components::model_common::{material_fingerprint, verify_fingerprint};
}

/// What is known about the models Lattice ships a profile for.
pub mod model_profile {
    pub use crate::profile::{context_window, effort_rungs, lookup, usage_fields};
}

/// The whole crate, for the `lattice` product crate that grew with it.
///
/// No promise of any kind: anything here can change or go away in any release.
/// If you need something from here, ask for it to become part of the stable
/// API instead.
pub mod unstable {
    pub use crate::contracts::document;
    pub use crate::kernel::compact::{compact, export, Compacted, Exported};
    pub use crate::kernel::host::run_bridge_child;
    pub use crate::kernel::router::Router;
    pub use crate::kernel::stream_host::{LedgerPath, StreamHost, StreamTemplate};

    pub mod background_aliases {
        pub use crate::background_aliases::*;
    }
    pub mod components {
        pub use crate::components::*;
    }
    pub mod contracts {
        pub use crate::contracts::*;
    }
    pub mod derived_pages {
        pub use crate::derived_pages::*;
    }
    pub mod kernel {
        pub use crate::kernel::*;
    }
    pub mod ledgers {
        pub use crate::ledgers::*;
    }
    pub mod memory {
        pub use crate::memory::*;
    }
    pub mod profile {
        pub use crate::profile::*;
    }
    pub mod shutdown {
        pub use crate::shutdown::*;
    }
    pub mod startup {
        pub use crate::startup::*;
    }
    pub mod timestamp {
        pub use crate::timestamp::*;
    }
    pub mod usage {
        pub use crate::usage::*;
    }
}
