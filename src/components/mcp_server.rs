//! One MCP server as a component: its confirmed tools, and the connection they
//! are called through.
//!
//! The server is started when one of its tools is first called, and what it
//! says about that tool is compared with what the person confirmed before the
//! call goes out. A call goes out once. What comes back is somebody else's
//! text: it is stored and shown, and never decides anything here.

mod result;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::time::Duration;

use rmcp::model::JsonObject;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::{interruption, mcp, settings};
use crate::contracts::component::{ComponentManifest, EffectSurface, PortDecl, RuntimeKind};
use crate::contracts::core_events as ce;
use crate::contracts::event::{EventDraft, EventEnvelope};
use crate::kernel::host::{Component, Ctx};
use crate::mcp::config::{Confirmed, Files, Reach, Server};
use crate::mcp::{secrets::Secrets, tools, CallFailure, Connection, Limits};

/// For an ending: the notice to the server, and its own end.
const END: Duration = Duration::from_secs(5);

/// The name of a server's component, and of its instance.
pub fn name(server: &str) -> String {
    format!("mcp-{server}")
}

/// The ledger gets a configuration when a component is replaced in a running
/// stream, so what an environment variable holds has no place in it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Settings {
    server: String,
    files: Files,
    reach: Reach,
    timeout_seconds: u64,
    confirmed: Confirmed,
}

/// The configuration of an instance.
pub fn config(server: &str, files: &Files, set_up: &Server, confirmed: &Confirmed) -> Value {
    json!(Settings {
        server: server.to_string(),
        files: files.clone(),
        reach: set_up.reach.clone(),
        timeout_seconds: set_up.timeout.as_secs(),
        confirmed: confirmed.clone(),
    })
}

pub fn manifest(server: &str, set_up: &Server, confirmed: &Confirmed) -> ComponentManifest {
    let name = name(server);
    // The limit for the start holds once more for the list of its tools
    let whole = Limits::own_server(set_up.timeout).start * 2 + set_up.timeout + END;
    ComponentManifest {
        version: env!("CARGO_PKG_VERSION").to_string(),
        runtime: RuntimeKind::Inproc,
        entry: format!("builtin:{name}"),
        inputs: vec![
            PortDecl::new("execute", &[ce::TOOL_EXEC_STARTED]),
            PortDecl::new("control", &[ce::INTERRUPTED]),
        ],
        outputs: vec![
            PortDecl::new("outcome", &[ce::TOOL_EXEC_COMPLETED]),
            PortDecl::new("interrupted", &[ce::INTERRUPTED]),
            // For frontends, which read it off the ledger; no wire needed
            PortDecl::new("state", &[mcp::STATE]),
        ],
        // A local process with the person's own rights
        capabilities: Some(EffectSurface {
            executes: true,
            reads: vec!["*".into()],
            writes: vec!["*".into()],
            network: vec!["*".into()],
            ..Default::default()
        }),
        implements: vec!["tool-provider".to_string()],
        tools: confirmed
            .tools
            .iter()
            .map(|tool| tool.declaration.clone())
            .collect(),
        handle_timeout_ms: Some(whole.as_millis() as u64),
        name,
        ..Default::default()
    }
}

/// What the component needs of a connection.
trait Talk: Send {
    /// The fingerprint of each tool that the server has now, by its own names.
    fn list(&mut self, server: &str, cancel: &CancellationToken) -> Result<Offered, CallFailure>;
    fn call(
        &mut self,
        tool: &str,
        arguments: JsonObject,
        cancel: &CancellationToken,
    ) -> Result<Value, CallFailure>;
}

impl Talk for Connection {
    fn list(&mut self, server: &str, cancel: &CancellationToken) -> Result<Offered, CallFailure> {
        // As when they were confirmed: of two with one name there is neither
        let listed = self.list_tools(cancel)?;
        let offered = tools::offer_all(server, &listed, self.marks()).tools;
        let offered = offered.into_iter();
        Ok(offered.map(|tool| (tool.name, tool.fingerprint)).collect())
    }
    fn call(
        &mut self,
        tool: &str,
        arguments: JsonObject,
        cancel: &CancellationToken,
    ) -> Result<Value, CallFailure> {
        Connection::call(self, tool, arguments, cancel)
    }
}

/// Why there is no answer, in words that can be recorded.
struct NoAnswer {
    problem: String,
    interrupted: bool,
    may_have_run: bool,
    refused: bool,
    connection_ended: bool,
}

impl NoAnswer {
    fn of(failure: &CallFailure, secrets: &Secrets) -> Self {
        Self {
            problem: failure.said(secrets),
            interrupted: failure.interrupted,
            may_have_run: failure.may_have_run,
            refused: failure.refused,
            connection_ended: failure.connection_ended,
        }
    }
}

type Offered = BTreeMap<String, String>;
type Opened = (Box<dyn Talk>, Secrets);
type Open = Box<dyn FnMut(&Settings, &CancellationToken) -> Result<Opened, NoAnswer> + Send>;

pub struct McpServer {
    settings: Result<Settings, String>,
    open: Open,
    session: Option<Session>,
}

struct Session {
    talk: Box<dyn Talk>,
    secrets: Secrets,
    offered: Offered,
}

impl McpServer {
    pub fn from_config(config: Option<&Value>) -> Self {
        Self::connecting(config, Box::new(start))
    }

    fn connecting(config: Option<&Value>, open: Open) -> Self {
        let config = config.cloned().unwrap_or_default();
        Self {
            settings: serde_json::from_value(config).map_err(|error| error.to_string()),
            open,
            session: None,
        }
    }

    /// The payload that ends the call, or a call that was cut off and may have
    /// had an effect.
    fn carry_out(
        &mut self,
        event: &EventEnvelope,
        ctx: &mut Ctx,
        settings: &Settings,
    ) -> Result<Value, NoAnswer> {
        let tool = event.payload["tool"].as_str().unwrap_or_default();
        let confirmed = settings
            .confirmed
            .tools
            .iter()
            .find(|confirmed| confirmed.offered_as == tool)
            .expect("only confirmed tools get here");
        // The kernel records nothing but an object here
        let arguments = event.payload["arguments"].as_object();
        let arguments = arguments.cloned().unwrap_or_default();
        let cancel = ctx.cancellation();
        if self.session.is_none() {
            let session = self.connect(settings, &cancel)?;
            ctx.emit("state", session.state(settings, &event.id));
            self.session = Some(session);
        }
        let session = self.session.as_mut().expect("connected just now");
        if session.offered.get(&confirmed.name) != Some(&confirmed.fingerprint) {
            let how = match session.offered.contains_key(&confirmed.name) {
                true => "describes this tool differently than when the user confirmed it",
                false => "no longer offers this tool",
            };
            let server = &settings.server;
            let problem = format!(
                "The server {server} {how}, so it was not called. The user can look at the \
                 changes and confirm them with `lattice mcp check {server}`"
            );
            return Ok(failed("mcp.tool_changed", &problem, "environment"));
        }
        match session.talk.call(&confirmed.name, arguments, &cancel) {
            Ok(answer) => {
                let place = ctx.ledger_path().map(std::path::Path::to_path_buf);
                Ok(result::payload(answer, place.as_deref(), &session.secrets))
            }
            Err(failure) => {
                let failure = NoAnswer::of(&failure, &session.secrets);
                if failure.connection_ended {
                    let state = json!({"server": settings.server, "state": "disconnected",
                        "problem": failure.problem});
                    ctx.emit("state", EventDraft::new(mcp::STATE, &[&event.id], state));
                    self.session = None;
                }
                Err(failure)
            }
        }
    }

    fn connect(
        &mut self,
        settings: &Settings,
        cancel: &CancellationToken,
    ) -> Result<Session, NoAnswer> {
        let (mut talk, secrets) = (self.open)(settings, cancel)?;
        let offered = talk.list(&settings.server, cancel).map_err(|failure| {
            let failure = NoAnswer::of(&failure, &secrets);
            NoAnswer {
                problem: format!("the server did not list its tools: {}", failure.problem),
                // Asking for the list is not the call
                may_have_run: false,
                ..failure
            }
        })?;
        Ok(Session {
            talk,
            secrets,
            offered,
        })
    }
}

impl Session {
    /// What a frontend shows about this server from now on.
    fn state(&self, settings: &Settings, cause: &str) -> EventDraft {
        let confirmed: BTreeMap<_, _> = settings
            .confirmed
            .tools
            .iter()
            .map(|tool| (&tool.name, &tool.fingerprint))
            .collect();
        let changed: Vec<_> = confirmed
            .iter()
            .filter(|(name, fingerprint)| self.offered.get(**name) != Some(fingerprint))
            .map(|(name, _)| name)
            .collect();
        let new = self.offered.keys();
        let new = new.filter(|name| !confirmed.contains_key(name));
        let new: Vec<_> = new.map(|name| self.secrets.cover(name)).collect();
        let state = json!({"server": settings.server, "state": "connected",
            "era": settings.confirmed.era, "changedTools": changed, "newTools": new});
        EventDraft::new(mcp::STATE, &[cause], state)
    }
}

fn start(settings: &Settings, cancel: &CancellationToken) -> Result<Opened, NoAnswer> {
    let (server, secrets) = settings
        .reach
        .fill(&settings.files, &settings.server)
        .map_err(|problem| NoAnswer::of(&CallFailure::before(problem), &Secrets::default()))?;
    let limits = Limits::own_server(Duration::from_secs(settings.timeout_seconds));

    let era = settings.confirmed.era;
    match Connection::to(server, era, limits, cancel) {
        Ok(connection) => Ok((Box::new(connection), secrets)),
        Err(failure) => {
            let failure = NoAnswer::of(&failure, &secrets);
            let problem = match failure.interrupted {
                true => failure.problem,
                false => format!(
                    "{}. The user can look into it with `lattice mcp check {}`",
                    failure.problem, settings.server
                ),
            };
            Err(NoAnswer { problem, ..failure })
        }
    }
}

fn failed(code: &str, message: &str, blame: &str) -> Value {
    json!({"status": "error", "error": {"code": code, "message": message, "blame": blame,
        "retryable": false, "transient": false}})
}

/// Whether the person stopped this call while it was waiting its turn.
fn withdrawn(event: &EventEnvelope, ctx: &Ctx) -> std::io::Result<bool> {
    match ctx.cancelled() || ctx.log().is_empty() {
        true => Ok(ctx.cancelled()),
        false => interruption::covers(ctx.log(), event),
    }
}

impl Component for McpServer {
    fn handle(&mut self, port: &str, event: &EventEnvelope, ctx: &mut Ctx) {
        // An interrupt reaches the work through the cancellation of its delivery
        if port != "execute" {
            return;
        }
        let tool = event.payload["tool"].as_str().unwrap_or_default();
        let settings = match &self.settings {
            Ok(settings) => settings.clone(),
            // Without settings no tool is known to be this one's
            Err(problem) => {
                if tool.starts_with("mcp__") {
                    finish(event, ctx, settings::refusal("mcp", problem));
                }
                return;
            }
        };
        let confirmed = &settings.confirmed.tools;
        if !confirmed.iter().any(|known| known.offered_as == tool) {
            return; // someone else's tool; the fan-out convention is silence
        }
        match withdrawn(event, ctx) {
            Ok(false) => {}
            Ok(true) => {
                let stopped = "Interrupted before the server was called.";
                let stopped = json!({"status": "cancelled", "result": stopped});
                return finish(event, ctx, stopped);
            }
            Err(error) => {
                let problem = format!("cannot tell whether this call was interrupted: {error}");
                let payload = failed("tool.history_read_failed", &problem, "environment");
                return finish(event, ctx, payload);
            }
        }
        let failure = match self.carry_out(event, ctx, &settings) {
            Ok(payload) => return finish(event, ctx, payload),
            Err(failure) => failure,
        };
        if failure.interrupted && failure.may_have_run {
            // Not a failure, and not a success: nobody knows
            let by = interruption::stopped_by(ctx, &[&event.id]).unwrap_or("user");
            let details = json!({"mayHaveRun": true, "problem": failure.problem});
            let payload = json!({"by": by, "call": event.payload["call"], "details": details});
            let interrupted = EventDraft::new(ce::INTERRUPTED, &[&event.id], payload);
            ctx.emit("interrupted", interrupted);
            return;
        }
        let server = &settings.server;
        let problem = &failure.problem;
        let payload = match (failure.interrupted, failure.may_have_run) {
            (true, _) => {
                let stopped = "Interrupted before the server got the call.";
                json!({"status": "cancelled", "result": stopped})
            }
            // The server's own error, which says what was wrong with the call
            (false, true) if failure.refused => failed(
                "mcp.refused",
                &format!("The MCP server {server} answered with an error: {problem}"),
                "request",
            ),
            (false, true) => result::unknown(&format!(
                "The MCP server {server} got the call, and there is no result: {problem}"
            )),
            (false, false) => {
                let message = format!("The MCP server {server} was not called: {problem}");
                failed("mcp.not_called", &message, "environment")
            }
        };
        finish(event, ctx, payload);
    }
}

fn finish(event: &EventEnvelope, ctx: &mut Ctx, mut payload: Value) {
    payload["call"] = event.payload["call"].clone();
    ctx.emit(
        "outcome",
        EventDraft::new(ce::TOOL_EXEC_COMPLETED, &[&event.id], payload),
    );
}
