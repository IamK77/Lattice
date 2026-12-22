pub mod background_aliases;
pub mod components;
pub mod conformance;
pub mod contracts;
pub mod derived_pages;
pub mod kernel;
pub mod ledgers;
pub mod memory;
pub mod profile;
pub mod shutdown;
pub mod startup;
pub mod timestamp;

pub use contracts::assembly::{parse_endpoint, AssemblyManifest, ComponentInstance, Wire};
pub use contracts::component::{
    deferred_dispatcher_decl, ComponentManifest, EffectSurface, PortDecl, RuntimeKind,
    WireSuggestion, DEFERRED_DISPATCHER,
};
pub use contracts::core_events;
pub use contracts::document;
pub use contracts::event::{EventDraft, EventEnvelope, EventTypeDecl, StreamRef, ENVELOPE_VERSION};
pub use contracts::profile::{check_claim, core_profiles, PortProfile};
pub use kernel::compact::{compact, export, Compacted, Exported};
pub use kernel::host::{
    run_bridge_child, Component, Ctx, Factory, ForeignReaders, Injector, Kernel, KernelError,
    KernelOptions, KERNEL_SOURCE,
};
pub use kernel::inspect::{inspect_assembly, InspectionIssue};
pub use kernel::log::{AuditViolation, EventLog, LogReader, Redactor};
pub use kernel::router::Router;
pub use kernel::stream_host::{LedgerPath, StreamHost, StreamTemplate};
pub use tokio_util::sync::CancellationToken;
