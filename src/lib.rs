// Everything that moved to `lattice-core` keeps the path it had here.
pub use lattice_core::unstable::contracts::core_events;
pub use lattice_core::unstable::{
    background_aliases, compact, contracts, document, export, kernel, ledgers, memory, profile,
    run_bridge_child, shutdown, startup, timestamp, usage, Compacted, Exported, LedgerPath, Router,
    StreamHost, StreamTemplate,
};
pub use lattice_core::{
    check_claim, conformance, core_profiles, deferred_dispatcher_decl, inspect_assembly,
    parse_endpoint, AssemblyManifest, AuditViolation, CancellationToken, Component,
    ComponentInstance, ComponentManifest, Ctx, EffectSurface, EventDraft, EventEnvelope, EventLog,
    EventTypeDecl, Factory, ForeignReaders, Injector, InspectionIssue, Kernel, KernelError,
    KernelOptions, LogReader, PortDecl, PortProfile, Redactor, RuntimeKind, StreamRef, Wire,
    WireSuggestion, DEFERRED_DISPATCHER, ENVELOPE_VERSION, KERNEL_SOURCE,
};

#[cfg(test)]
#[path = "../tests/common/own_home.rs"]
mod own_home;

pub mod checkpoint;
pub mod components;
pub mod daemon;
pub mod edit_diff;
pub mod editor;
pub mod experts;
mod fetch;
mod file_lock;
pub mod input_latency;
mod json_file;
pub mod mathtext;
pub mod mcp;
pub mod models;
pub mod overlay;
pub mod preferences;
pub mod preset;
pub mod product_assembly;
pub mod prompts;
pub mod recovery;

/// The Cargo package version, prefixed with `v`. Ordinary builds add a `dev`
/// prerelease identifier and, when available, the source commit as metadata.
/// Official release builds explicitly confirm the version through `build.rs`.
pub const VERSION: &str = env!("LATTICE_VERSION");
pub mod richtext;
pub mod session;
pub mod skills;
pub mod subagent_host;
pub mod undo;
pub mod view;
pub mod workshop;
pub mod wrap;

pub use daemon::{ClientMessage, ServerMessage};
pub use editor::Editor;
pub use session::{
    render_line, CatalogNote, FrontendCommand, RenderCostNote, RenderEvent, Session,
};
pub use view::{
    ingest, Assembled, Entry, Material, ToolCard, ToolStatus, Usage, UsageReport, View,
};
