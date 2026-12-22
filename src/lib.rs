// Everything `lattice-core` offers keeps the path it had before it moved there.
pub use lattice_core::{
    background_aliases, check_claim, compact, conformance, contracts, core_events, core_profiles,
    deferred_dispatcher_decl, document, export, inspect_assembly, kernel, ledgers, memory,
    parse_endpoint, profile, run_bridge_child, shutdown, startup, timestamp, AssemblyManifest,
    AuditViolation, CancellationToken, Compacted, Component, ComponentInstance, ComponentManifest,
    Ctx, EffectSurface, EventDraft, EventEnvelope, EventLog, EventTypeDecl, Exported, Factory,
    ForeignReaders, Injector, InspectionIssue, Kernel, KernelError, KernelOptions, LedgerPath,
    LogReader, PortDecl, PortProfile, Redactor, Router, RuntimeKind, StreamHost, StreamRef,
    StreamTemplate, Wire, WireSuggestion, DEFERRED_DISPATCHER, ENVELOPE_VERSION, KERNEL_SOURCE,
};

pub mod checkpoint;
pub mod components;
pub mod daemon;
pub mod edit_diff;
pub mod editor;
pub mod experts;
mod fetch;
pub mod input_latency;
pub mod mathtext;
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
pub mod subagent_host;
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
