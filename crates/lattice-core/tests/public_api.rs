//! The stable API, spelled out. Removing an item or changing its signature
//! stops this file from compiling: that is a breaking change, which belongs in
//! a new minor version with migration notes. Additions are not caught here;
//! review decides whether they belong in the stable API, and then in this file.
// The types are the point here, and `..Default::default()` is how options are
// meant to be built.
#![allow(clippy::type_complexity, clippy::needless_update)]

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::Duration;

use lattice_core::*;
use serde_json::{json, Value};

type Examine = fn(&ComponentManifest, Option<Factory>, &conformance::ExamOptions) -> Vec<String>;

#[test]
fn contracts() {
    let wire: Wire = Wire::new("a.out", "b.in");
    let Wire { from: _, to: _ } = &wire;
    let instance: ComponentInstance = ComponentInstance::new("a", Some(json!({})));
    let ComponentInstance {
        component: _,
        requires: _,
        config: _,
    } = &instance;
    let assembly = AssemblyManifest {
        instances: [("a".to_string(), instance)].into(),
        wires: vec![wire],
    };
    assert_eq!(parse_endpoint(&assembly.wires[0].from), Some(("a", "out")));

    let effects = EffectSurface {
        reads: Vec::<String>::new(),
        writes: Vec::<String>::new(),
        network: Vec::<String>::new(),
        executes: false,
        reversible: true,
        admits: None::<String>,
    };
    let manifest = ComponentManifest {
        name: "a".into(),
        version: "1".into(),
        runtime: RuntimeKind::Inproc,
        entry: "builtin:a".into(),
        inputs: vec![PortDecl::new("in", &[core_events::USER_MESSAGE])],
        outputs: vec![],
        events: vec![
            EventTypeDecl::new("a.happened", "Something happened"),
            EventTypeDecl::decision("a.decided", "Something was decided")
                .with_schema(json!({"type": "object"}))
                .with_documents(&["text"])
                .redacting(),
        ],
        default_wiring: vec![WireSuggestion {
            from: "a.out".into(),
            to: "loop.input".into(),
        }],
        capabilities: Some(effects),
        implements: vec![],
        tools: vec![deferred_dispatcher_decl()],
        prompt: None,
        handle_timeout_ms: None::<u64>,
        concurrency: None::<usize>,
        bridge: None::<u32>,
        bridge_features: vec![String::new()],
        ..Default::default()
    };
    let _ = RuntimeKind::Process;
    let EventTypeDecl {
        event_type: _,
        decision: _,
        description: _,
        schema: _,
        documents: _,
        redacted: _,
    } = manifest.events[1].clone();
    let PortDecl { name: _, events: _ } = manifest.inputs[0].clone();
    assert_eq!(manifest.tools[0]["name"], DEFERRED_DISPATCHER);
    let profiles: Vec<PortProfile> = core_profiles();
    let _: Vec<String> = check_claim(&manifest, &profiles[0]);
    let PortProfile {
        name: _,
        version: _,
        inputs: _,
        outputs: _,
    } = profiles[0].clone();
    let registry: HashMap<String, ComponentManifest> = [("a".to_string(), manifest)].into();
    let issues: Vec<InspectionIssue> = inspect_assembly(&assembly, &registry);
    let _: Option<(&String, &String)> = issues.first().map(|i| (&i.location, &i.problem));
}

#[test]
fn events() {
    let draft: EventDraft = EventDraft::new(core_events::USER_MESSAGE, &[], json!({"text": "hi"}))
        .with_reason("because")
        .with_origin("other", "ev_1");
    let EventDraft {
        event_type: _,
        causes: _,
        origin,
        payload: _,
        reason: _,
    } = draft;
    let StreamRef {
        stream: _,
        event: _,
    } = origin.unwrap();
    let read = |e: EventEnvelope| {
        let _: (u32, u64) = (e.v, e.seq);
        let _: [String; 5] = [e.id, e.stream, e.time, e.event_type, e.source];
        let _: (Vec<String>, Option<StreamRef>) = (e.causes, e.origin);
        let _: (Option<String>, Value) = (e.reason, e.payload);
    };
    let _: fn(EventEnvelope) = read;
    let _: u32 = ENVELOPE_VERSION;
    let _: fn() -> Vec<EventTypeDecl> = core_events::core_event_decls;
    let _: fn(&str) -> bool = core_events::is_outcome;
    let _: fn(&EventEnvelope, &str) -> bool = core_events::ends_call;
    let _: fn(&[EventEnvelope], &str) -> bool = core_events::has_outcome;
    let _: fn(&Value) -> String = core_events::reasoning_text;
    let _: [&str; 19] = [
        core_events::USER_MESSAGE,
        core_events::EXTERNAL_INPUT,
        core_events::WAKE,
        core_events::MODEL_CALL_STARTED,
        core_events::MODEL_CALL_COMPLETED,
        core_events::TOOL_EXEC_STARTED,
        core_events::TOOL_EXEC_COMPLETED,
        core_events::INTERRUPTED,
        core_events::ERROR,
        core_events::OUTPUT_REPLY,
        core_events::TURN_STARTED,
        core_events::TURN_COMPLETED,
        core_events::COMPONENT_CRASHED,
        core_events::DEADLINE_EXCEEDED,
        core_events::COMPONENT_INSTALLED,
        core_events::COMPONENT_REMOVED,
        core_events::COMPONENT_REPLACED,
        core_events::STREAM_OPENED,
        core_events::STREAM_RESUMED,
    ];
}

/// A component touches everything a component is given.
struct Everything;
impl Component for Everything {
    fn restore(&mut self, ctx: &mut Ctx) {
        ctx.set_prompt(Some("fragment".into()));
    }
    fn handle(&mut self, port: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        let _: (&str, &LogReader) = (ctx.source(), ctx.log());
        let _: (bool, CancellationToken) = (ctx.cancelled(), ctx.cancellation());
        let _: Result<Value, String> = ctx.document(&event.payload);
        let _: Option<&Path> = ctx.ledger_path();
        let _: (Option<&LogReader>, Vec<String>) = (ctx.foreign_log("x"), ctx.foreign_streams());
        let _: (Vec<(String, String)>, Vec<Value>) = (ctx.prompt_fragments(), ctx.tool_decls());
        let _: Injector = ctx.injector();
        ctx.notify(json!({}));
        ctx.emit(port, EventDraft::new(core_events::WAKE, &[], json!({})));
        ctx.fail("example", "message", &[]);
    }
}

#[test]
fn kernel() {
    type Registry = HashMap<String, ComponentManifest>;
    type Factories = HashMap<String, Factory>;
    type Start = fn(
        &AssemblyManifest,
        &Registry,
        &mut Factories,
        KernelOptions,
    ) -> Result<Kernel, KernelError>;
    type StartForeign = fn(
        &AssemblyManifest,
        &Registry,
        &mut Factories,
        KernelOptions,
        ForeignReaders,
    ) -> Result<Kernel, KernelError>;
    let _: [Start; 2] = [Kernel::start, Kernel::create_new];
    let _: [StartForeign; 2] = [Kernel::start_with_foreign, Kernel::create_new_with_foreign];
    let _: ForeignReaders = Arc::new(HashMap::<String, LogReader>::new());
    let _: Factory = Box::new(|_: Option<&Value>| Box::new(Everything) as Box<dyn Component>);
    let options = KernelOptions {
        stream: Some("s".into()),
        log_file: None::<PathBuf>,
        max_dispatch_per_run: 1000,
        stall_timeout: Duration::from_secs(1),
        grace_period: Duration::from_secs(1),
        shutdown_timeout: Duration::from_secs(1),
        child_env_deny: Vec::<String>::new(),
        stream_note: None::<Value>,
        redact: Vec::<String>::new(),
        ..Default::default()
    };
    let assembly = AssemblyManifest {
        instances: BTreeMap::new().into_iter().collect(),
        wires: vec![],
    };
    let mut kernel: Kernel =
        Kernel::start(&assembly, &HashMap::new(), &mut HashMap::new(), options).unwrap();
    let _: Option<Receiver<()>> = kernel.take_wake_receiver();
    kernel.set_notice_handler(|_: &str, _: &Value| {});
    let _: u64 = kernel.subscribe_log(|_: &EventEnvelope| {});
    let injector: Injector = kernel.injector("nobody");
    let _: fn(&Injector, &str, EventDraft) = Injector::emit;
    drop(injector);
    let _: Result<(), KernelError> = kernel.run_until_quiescent();
    let _: (&EventLog, &AssemblyManifest) = (kernel.log(), kernel.assembly());
    let _: &HashMap<String, ComponentManifest> = kernel.component_registry();
    let _: fn(
        &mut Kernel,
        ComponentManifest,
        &str,
        Option<Value>,
        &[Wire],
        &str,
        &[&str],
    ) -> Result<(), KernelError> = Kernel::install;
    let _: fn(&mut Kernel, &str, &str, &[&str]) -> Result<(), String> = Kernel::uninstall;
    let _: fn(&mut Kernel, &str, &str, Option<Value>, &str, &[&str]) -> Result<(), String> =
        Kernel::replace;
    let stop: StopHandle = kernel.stop_handle();
    let _: bool = stop.request("done".into(), None::<StreamRef>);
    kernel.run_until_quiescent().unwrap();
    assert!(kernel.is_stopping());
    kernel.drain_stopped_inputs();
    let log: EventLog = kernel.shutdown();
    assert!(log.get("missing").unwrap().is_none());
    let _: &str = KERNEL_SOURCE;
    let describe = |error: KernelError| match error {
        KernelError::Inspection(issues) => issues.len().to_string(),
        KernelError::MissingFactory(name) => name,
        KernelError::Io(error) | KernelError::Ledger(error) => error.to_string(),
        other => other.to_string(),
    };
    let _: fn(KernelError) -> String = describe;
}

#[test]
fn ledger() {
    let mut log: EventLog = EventLog::in_memory(core_events::core_event_decls(), "s");
    let said: EventEnvelope = log
        .append(
            EventDraft::new(core_events::USER_MESSAGE, &[], json!({"text": "hi"})),
            "ui",
        )
        .unwrap();
    let refused: AuditViolation = log
        .append(EventDraft::new("unknown", &[], json!({})), "ui")
        .unwrap_err();
    assert_eq!(refused.to_string(), "unregistered event type: unknown");
    let describe = |violation: AuditViolation| match violation {
        AuditViolation::UnregisteredType(text)
        | AuditViolation::UnknownCause(text)
        | AuditViolation::HistoryRead(text)
        | AuditViolation::MissingReason(text)
        | AuditViolation::LedgerWrite(text) => text,
        AuditViolation::InvalidPayload {
            event_type,
            problem,
        } => event_type + &problem,
        other => other.to_string(),
    };
    let _: fn(AuditViolation) -> String = describe;
    let _: Option<&io::Error> = log.write_failure();
    let _: (&str, usize, bool) = (log.stream(), log.len(), log.is_empty());
    let _: io::Result<Option<EventEnvelope>> = log.get(&said.id);
    let _: io::Result<Vec<EventEnvelope>> = log.replay(1);
    let _: [io::Result<bool>; 3] = [
        log.contains_id(&said.id),
        log.has_outcome(&said.id),
        log.any(|event| event.seq == 1),
    ];
    let _: io::Result<Option<u64>> = log.scan_back(|event, _| Ok(Some(event.seq)));

    let reader: LogReader = log.reader();
    let _: (&str, Option<&Path>) = (reader.stream(), reader.path());
    let _: (usize, bool, u64) = (reader.len(), reader.is_empty(), reader.snapshot_end());
    let _: Option<String> = reader.latest_id();
    let _: io::Result<Option<EventEnvelope>> = reader.get(&said.id);
    let _: io::Result<Vec<EventEnvelope>> = reader.replay(1);
    let _: [io::Result<bool>; 3] = [
        reader.contains_id(&said.id),
        reader.has_outcome(&said.id),
        reader.any(|event| event.seq == 1),
    ];
    fn pick(event: &EventEnvelope, nearby: Nearby<'_>) -> io::Result<Option<u64>> {
        let _: Option<Arc<EventEnvelope>> = nearby.get(&event.id)?;
        let _: bool = nearby.has_outcome(&event.id)?;
        Ok(Some(event.seq))
    }
    let latest: io::Result<Option<u64>> = reader.scan_back(pick);
    assert_eq!(latest.unwrap(), Some(1));
    let _: io::Result<Option<u64>> =
        reader.scan_back_types(&[core_events::USER_MESSAGE], |event, _| Ok(Some(event.seq)));
    let _: io::Result<()> = reader.visit_range(1, 1, |batch: &[Arc<EventEnvelope>]| {
        assert_eq!(batch.len(), 1);
        Ok(())
    });
    let _: io::Result<Vec<Arc<EventEnvelope>>> = reader.page_before(2, 10, 1024);
    let _: io::Result<bool> = reader.save_checkpoint("consumer", 1, 1, &1u64);
    let Checkpoint {
        through: _,
        state: _,
        cold_reason: _,
    }: Checkpoint<u64> = reader.load_checkpoint("consumer", 1, 1).unwrap();

    let redactor: Redactor = Redactor::new(["a-long-enough-secret".to_string()]);
    let mut value = json!({"text": "a-long-enough-secret"});
    redactor.apply(&mut value);
    assert!(!redactor.is_empty() && value["text"] != "a-long-enough-secret");
}

#[test]
fn stream_driver() {
    let assembly = AssemblyManifest {
        instances: [].into(),
        wires: vec![],
    };
    let kernel = Kernel::start(
        &assembly,
        &HashMap::new(),
        &mut HashMap::new(),
        KernelOptions::default(),
    )
    .unwrap();
    let driver: StreamDriver = StreamDriver::spawn(kernel);
    let events: Receiver<DriverEvent> = driver.subscribe();
    let _: LogReader = driver.reader();
    let _: Option<DriverEnd> = driver.ended();
    let _: fn(&StreamDriver, &str, &str, EventDraft) -> Result<(), DriverError> =
        StreamDriver::inject;
    let _: Result<(), DriverError> = driver.interrupt("ui", "interrupt");
    let read = |turn: TurnEnd| {
        let _: (EventEnvelope, Option<EventEnvelope>) = (turn.event, turn.reply);
        match turn.outcome {
            TurnOutcome::Completed
            | TurnOutcome::Unfinished
            | TurnOutcome::Interrupted
            | TurnOutcome::Failed
            | TurnOutcome::Unanswered => {}
            _ => {}
        }
    };
    let _: Result<(), DriverError> = driver.wait_turn(0, Duration::ZERO).map(read);
    driver.request_stop();
    let _: Result<EventLog, DriverError> = driver.stop();
    for event in events {
        match event {
            DriverEvent::Appended(event) => drop::<Arc<EventEnvelope>>(event),
            DriverEvent::Notice {
                source, payload, ..
            } => drop::<(String, Value)>((source, payload)),
            DriverEvent::Ended(end) => assert_eq!(end, DriverEnd::Stopped),
            _ => {}
        }
    }
    let describe = |error: DriverError| match error {
        DriverError::Ended(DriverEnd::LedgerFailed(why))
        | DriverError::Unreadable(why)
        | DriverError::LoopFailed(why) => why,
        DriverError::Ended(DriverEnd::Stopped | DriverEnd::Crashed) | DriverError::TimedOut => {
            String::new()
        }
        other => other.to_string(),
    };
    let _: fn(DriverError) -> String = describe;
}

#[test]
fn components() {
    let _: [(&str, fn() -> ComponentManifest); 8] = [
        (context_gate::NAME, context_gate::manifest),
        (minimal_loop::NAME, minimal_loop::manifest),
        (effects_policy::NAME, effects_policy::manifest),
        (openai_model::NAME, openai_model::manifest),
        (anthropic_model::NAME, anthropic_model::manifest),
        (responses_model::NAME, responses_model::manifest),
        (interactions_model::NAME, interactions_model::manifest),
        (scripted_model::NAME, scripted_model::manifest),
    ];
    let _: [Factory; 8] = [
        Box::new(|c| Box::new(context_gate::ContextGate::from_config(c))),
        Box::new(|c| Box::new(minimal_loop::MinimalLoop::from_config(c))),
        Box::new(|c| Box::new(effects_policy::EffectsPolicy::from_config(c))),
        Box::new(|c| Box::new(openai_model::OpenAiModel::from_config(c))),
        Box::new(|c| Box::new(anthropic_model::AnthropicModel::from_config(c))),
        Box::new(|c| Box::new(responses_model::ResponsesModel::from_config(c))),
        Box::new(|c| Box::new(interactions_model::InteractionsModel::from_config(c))),
        Box::new(|c| Box::new(scripted_model::ScriptedModel::from_config(c))),
    ];
    let _: [&str; 8] = [
        context_gate::SUMMARY,
        context_gate::DECISION,
        context_gate::COMPACT_CHANNEL,
        context_gate::MODEL_CHANNEL,
        context_gate::EFFORT_CHANNEL,
        context_gate::CONDENSE_PURPOSE,
        minimal_loop::WAITING,
        effects_policy::DECISION,
    ];
    let _: fn(&[Value]) -> String = model_common::material_fingerprint;
    let _: fn(&[Value], Option<&str>) -> Result<(), String> = model_common::verify_fingerprint;
    let _: fn(&str) -> Option<Value> = model_profile::lookup;
    let _: fn(&str) -> Option<u64> = model_profile::context_window;
    let _: fn(&str) -> serde_json::Map<String, Value> = model_profile::usage_fields;
    let _: fn(&str) -> Vec<String> = model_profile::effort_rungs;
}

#[test]
fn conformance_exams() {
    use conformance::ExamOptions;
    let _ = ExamOptions {
        samples: Vec::<EventDraft>::new(),
        config: None::<Value>,
        child_env_deny: Vec::<String>::new(),
        ..Default::default()
    };
    let _: fn(&ComponentManifest, Option<Factory>, &str, &ExamOptions) -> Vec<String> =
        conformance::examine_tool_provider;
    let _: fn(&ComponentManifest, &ExamOptions) -> Vec<String> = conformance::examine_bridge;
    let _: [Examine; 4] = [
        conformance::examine_model_adapter,
        conformance::examine_context_manager,
        conformance::examine_policy,
        conformance::examine_frontend,
    ];
}

#[test]
fn branches() {
    let _: fn(&Path, u64, &Path, &str) -> io::Result<()> = EventLog::fork;
    let point: fn(&Path) -> io::Result<Option<BranchPoint>> = EventLog::branch_point;
    let _: fn(&Path) -> io::Result<Vec<PathBuf>> = EventLog::branches;
    let _: fn(&Path) -> io::Result<()> = EventLog::remove;
    let read = |point: BranchPoint| -> (String, PathBuf, u64) {
        (point.stream, point.path, point.through)
    };
    assert!(point(Path::new("no-such-ledger"))
        .map(|point| point.map(read))
        .is_err());
}
