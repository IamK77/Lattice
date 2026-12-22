//! The exam for the protocol itself, whatever the component's role.
//!
//! It plays the core's side by hand, because the kernel never sends what a
//! component has to put up with: lines and fields from a later version, and a
//! cancellation the moment a delivery arrives. Starting the process, the first
//! line, and reading its answers are the bridge's own.

use std::collections::{BTreeSet, HashSet};
use std::time::Instant;

use super::*;
use crate::components::model_common::material_fingerprint;
use crate::conformance::BridgeExamOptions;
use crate::contracts::component::RuntimeKind;
use crate::contracts::core_events as ce;
use crate::kernel::log::AuditViolation;

/// How long the first answer may take, and later ones too if the manifest sets
/// no deadline. The component may have to start an interpreter first.
const PATIENCE: Duration = Duration::from_secs(10);
/// How long it may take to exit once told to. The kernel is less patient and
/// sends signals, but here a busy machine must not fail a component.
const FAREWELL: Duration = Duration::from_secs(5);

/// How much of what it sent is looked at. Something it left running could go on
/// sending.
const MOST_LINES: usize = 10_000;
const TOO_MANY: &str = "it sent more than one `processed` for a delivery";

/// See [`crate::conformance::examine_bridge`].
pub(crate) fn examine_bridge(
    manifest: &ComponentManifest,
    options: &BridgeExamOptions,
) -> Vec<String> {
    if manifest.runtime != RuntimeKind::Process {
        return vec!["it does not run in a process of its own".into()];
    }
    if let Some(problem) = protocol::unsupported(manifest) {
        return vec![problem];
    }
    let problems = sit(manifest, options, false);
    if !problems.is_empty() || !reads_history(manifest) {
        return problems;
    }
    // A component that reads must also get along with reads that fail.
    let problems = sit(manifest, options, true).into_iter();
    problems
        .map(|problem| format!("when its history cannot be read, {problem}"))
        .collect()
}

fn reads_history(manifest: &ComponentManifest) -> bool {
    let features = protocol::shared_features(manifest);
    features.iter().any(|name| name == protocol::HISTORY_READ)
}

fn sit(manifest: &ComponentManifest, options: &BridgeExamOptions, broken: bool) -> Vec<String> {
    let mut log = EventLog::in_memory(ce::core_event_decls(), "exam");
    if let Err(error) = log.register_types(&manifest.events) {
        return vec![format!("its event types cannot be registered: {error}")];
    }
    let (central, sent) = mpsc::channel();
    let (wake, _wakes) = mpsc::channel();
    let (overheard, lines) = mpsc::channel();
    let config = options.config.clone();
    let foreign = Arc::default();
    let mut seat = BridgeSeat::new(
        "candidate",
        manifest,
        config,
        &options.env_deny,
        &log,
        &foreign,
    );
    seat.overheard = Some(overheard);
    if let Some(history) = &mut seat.history {
        history.broken = broken;
    }
    let mut candidate = match materialise(&seat, &central, &wake) {
        Ok(child) => child,
        Err(error) => return vec![format!("its process could not be started: {error}")],
    };

    let mut problems = Vec::new();
    let mut delivered = HashSet::new();
    let deadline = manifest.handle_timeout_ms.map(Duration::from_millis);
    let mut limit = deadline.unwrap_or(PATIENCE).max(PATIENCE);
    let asked = deliveries(manifest, &options.samples);
    candidate.input.control(json!({"exam.unknown": {}}));
    // Every port once, and then the first one again, cancelled at once.
    let plain = asked.iter().map(|asked| (asked, false));
    let again = asked.first().filter(|_| !broken).map(|asked| (asked, true));
    for ((port, draft), cancelled) in plain.chain(again) {
        let event = match log.append(draft.clone(), "exam") {
            Ok(event) => event,
            Err(problem) => {
                problems.push(format!(
                    "the sample for port {port} is not valid: {problem}"
                ));
                break;
            }
        };
        delivered.insert(event.id.clone());
        if let Err(problem) = deliver(&mut candidate, port, &event, cancelled, limit) {
            problems.push(problem);
            break;
        }
        limit = deadline.unwrap_or(PATIENCE).max(Duration::from_secs(1));
    }

    candidate.input.control(json!({"stop": {}}));
    candidate.input.close();
    let answered = problems.is_empty();
    if answered && !exits(candidate.pid, FAREWELL) {
        problems.push("it did not exit when told to stop".into());
    }
    // Before its exit is collected, while the id is still its own.
    kill_group(candidate.pid);
    let _ = candidate.child.wait();
    candidate.input.abandon();
    // Whatever it left running outside its group may hold its output open for
    // good. That is allowed, so the reader is then left behind.
    let patience = Instant::now() + Duration::from_secs(1);
    while !candidate.reader.is_finished() && Instant::now() < patience {
        std::thread::sleep(Duration::from_millis(5));
    }

    if answered && candidate.processed.try_recv().is_ok() {
        problems.push(TOO_MANY.into());
    }
    let reads = reads_history(manifest);
    let mut refused: BTreeSet<String> = lines
        .try_iter()
        .take(MOST_LINES)
        .filter_map(|line| match line.get("read") {
            Some(_) if !reads => Some("it sent `read` without declaring history.read".into()),
            _ => misshapen(line),
        })
        .collect();
    for message in sent.try_iter().take(MOST_LINES) {
        if let Message::Emission { port, draft, .. } = message {
            refused.extend(refusal(manifest, &mut log, &delivered, &port, draft));
        }
    }
    problems.extend(refused);
    problems
}

/// One delivery for each input port that can get one.
fn deliveries(manifest: &ComponentManifest, samples: &[EventDraft]) -> Vec<(String, EventDraft)> {
    let sample = |wanted: &String| {
        let own = samples.iter().find(|draft| draft.event_type == *wanted);
        own.cloned().or_else(|| core_sample(wanted, manifest))
    };
    let ports = manifest.inputs.iter();
    ports
        .filter_map(|port| Some((port.name.clone(), port.events.iter().find_map(sample)?)))
        .collect()
}

/// A small valid event of a type that reaches components in practice.
fn core_sample(wanted: &str, manifest: &ComponentManifest) -> Option<EventDraft> {
    let payload = match wanted {
        "*" => return core_sample(ce::USER_MESSAGE, manifest),
        ce::USER_MESSAGE | ce::OUTPUT_REPLY => json!({"text": "exam"}),
        ce::EXTERNAL_INPUT => json!({"channel": "exam"}),
        ce::WAKE => json!({"source": "exam"}),
        ce::MODEL_CALL_STARTED => {
            let fingerprint = material_fingerprint(&[]);
            json!({"model": "exam", "input": {"parts": [], "fingerprint": fingerprint}})
        }
        ce::MODEL_CALL_COMPLETED => json!({"status": "ok", "text": "exam"}),
        // The kernel sends a component only calls to tools it declares.
        ce::TOOL_EXEC_STARTED => {
            let tool = manifest
                .tools
                .first()
                .and_then(|tool| tool["name"].as_str());
            json!({"call": "exam", "tool": tool.unwrap_or("exam"), "arguments": {}})
        }
        ce::TOOL_EXEC_COMPLETED => json!({"call": "exam", "status": "ok", "result": "exam"}),
        ce::INTERRUPTED => json!({"by": "exam"}),
        ce::ERROR => json!({"code": "exam", "message": "exam"}),
        ce::COMPONENT_CRASHED => json!({"component": "exam"}),
        ce::TURN_STARTED | ce::TURN_COMPLETED => json!({}),
        _ => return None,
    };
    Some(EventDraft::new(wanted, &[], payload))
}

fn deliver(
    candidate: &mut BridgeChild,
    port: &str,
    event: &EventEnvelope,
    cancelled: bool,
    limit: Duration,
) -> Result<(), String> {
    let mut line = deliver_line(port, event);
    line["deliver"]["exam"] = json!("a field of a later version");
    line["deliver"]["event"]["exam"] = json!("a field of a later version");
    candidate.input.deliver(line);
    if cancelled {
        candidate.input.control(json!({"cancel": {}}));
    }
    let what = format!(
        "a{} delivery of {} on port {port} (unknown lines and fields before and in it \
         have to be ignored)",
        if cancelled { " cancelled" } else { "" },
        event.event_type,
    );
    match candidate.processed.recv_timeout(limit) {
        // A second one belongs to no delivery, and would pass for the next one's.
        Ok(()) => match candidate.processed.recv_timeout(Duration::from_millis(50)) {
            Ok(()) => Err(TOO_MANY.into()),
            Err(_) => Ok(()),
        },
        Err(mpsc::RecvTimeoutError::Timeout) => {
            Err(format!("no `processed` within {limit:?} after {what}"))
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            Err(format!("it closed its output instead of answering {what}"))
        }
    }
}

/// How a line breaks its schema. The core itself drops what does not fit, and
/// the component would never know.
fn misshapen(line: Value) -> Option<String> {
    let schemas = [
        ("emit", include_str!("../../../../schemas/bridge/emit.json")),
        (
            "processed",
            include_str!("../../../../schemas/bridge/processed.json"),
        ),
        (
            "notice",
            include_str!("../../../../schemas/bridge/notice.json"),
        ),
        ("read", include_str!("../../../../schemas/bridge/read.json")),
    ];
    let (kind, schema) = schemas.iter().find(|(kind, _)| line.get(kind).is_some())?;
    let schema = serde_json::from_str(schema).expect("the schema is valid JSON");
    let error = jsonschema::validate(&schema, &line).err()?;
    let (place, what) = (error.instance_path(), error.masked());
    Some(format!(
        "its `{kind}` line does not fit its schema: at {place}, {what}"
    ))
}

/// What the kernel would refuse about something the component sent.
fn refusal(
    manifest: &ComponentManifest,
    log: &mut EventLog,
    delivered: &HashSet<String>,
    port: &str,
    draft: EventDraft,
) -> Option<String> {
    let kind = draft.event_type.clone();
    let Some(declared) = manifest.outputs.iter().find(|out| out.name == port) else {
        return Some(format!(
            "it sent {kind} on port {port:?}, which it does not declare"
        ));
    };
    if !declared.events.contains(&kind) {
        return Some(format!(
            "it sent {kind:?} on port {port}, which does not declare that"
        ));
    }
    if draft.causes.iter().any(|cause| !delivered.contains(cause)) {
        return Some(format!(
            "its {kind} names a cause that was never delivered to it"
        ));
    }
    match log.append(draft, "candidate") {
        // A type of another component, whose schema is not known here.
        Ok(_) | Err(AuditViolation::UnregisteredType(_)) => None,
        Err(problem) => Some(format!("its {kind} is not valid: {problem}")),
    }
}

/// Wait for the process to exit without collecting it, so that its id cannot
/// be taken by another one before its group is killed.
fn exits(pid: i32, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let options = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        let waited = unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, options) };
        if waited != 0 || info.si_signo != 0 {
            return waited == 0;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_built_in_sample_is_a_valid_event() {
        let manifest = ComponentManifest::default();
        let mut log = EventLog::in_memory(ce::core_event_decls(), "exam");
        let mut tried = 0;
        for decl in ce::core_event_decls() {
            if let Some(sample) = core_sample(&decl.event_type, &manifest) {
                log.append(sample, "exam").unwrap();
                tried += 1;
            }
        }
        assert_eq!(tried, 13);
        assert!(core_sample("*", &manifest).is_some());
    }
}
