//! A connection to a server that speaks the Model Context Protocol and runs as
//! a local process, or somewhere else behind an address. The messages and the greeting are the official SDK's. Here
//! is what a tool call needs around them: a deadline, limits on what a server
//! can make us hold, and an end for the server and what it started.
//!
//! A call goes out once. If it was sent and no answer came, it may have
//! happened, and only the caller can find out. Nothing here sends it again.

pub mod config;
pub(crate) mod era;
mod headers;
pub(crate) mod http;
mod incoming;
mod process;
pub(crate) mod secrets;
pub mod setup;
#[cfg(all(test, unix))]
mod tests;
pub mod tools;
mod transport;

use std::ffi::{OsStr, OsString};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rmcp::model::{
    CallToolRequest, CallToolRequestParams, ClientCapabilities, ClientConfig, ClientRequest,
    Implementation, JsonObject, ListToolsRequest, PaginatedRequestParams, ProtocolVersion,
    ServerResult,
};
use rmcp::service::{
    serve_client_with_lifecycle, ClientInitializeError, ClientLifecycleMode, PeerRequestOptions,
    RunningService, ServiceError,
};
use rmcp::RoleClient;
use serde_json::Value;
use tokio::runtime::{Builder, Runtime};
use tokio_util::sync::CancellationToken;

use http::{Address, HttpTransport};
use process::ServerProcess;
use secrets::Secrets;
use transport::{SendError, State, Transport};

/// Errors carry text from the server, which has no length of its own.
const MAX_MESSAGE_CHARS: usize = 2_048;

/// Which of the two protocols a server speaks. A greeting belongs to the older
/// one only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Era {
    /// 2025-11-25 and before
    Greeting,
    /// 2026-07-28 and after
    Stateless,
}

/// A tool as the server describes it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ListedTool(pub serde_json::Value);

/// Read in one list. A server that has more is not one a person can look
/// through, and one that never stops has to be stopped.
const MOST_PAGES: usize = 100;
const MOST_TOOLS: usize = 1_000;

/// What a server says about itself. All of it is its own word.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct About {
    /// The version of the protocol that was agreed on
    pub protocol: String,
    /// The server's name and version
    pub name: Option<String>,
    /// How it wants to be used. This is for the person and never for the model.
    pub instructions: Option<String>,
}

/// What a server is allowed. Each user of a connection sets its own.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    /// The longest message taken from the server, in bytes with its line end
    pub answer_bytes: usize,
    /// The most values an answer may have, counting every string, number, list
    /// and so on. Each takes up to about 500 bytes of memory, however short it
    /// was written.
    pub answer_values: usize,
    /// The longest message sent to the server, in bytes with its line end
    pub request_bytes: usize,
    /// For the server to start and to agree on the protocol
    pub start: Duration,
    /// For one call
    pub call: Duration,
    /// For an idle server to follow each request to leave, before the next and
    /// harder one
    pub leave: Duration,
    /// The same after a call was given up, for a server that can wind down its
    /// work when told. With no time at all, it is killed at once.
    pub wind_down: Duration,
}

impl Limits {
    /// For a server that a person has set up.
    pub fn own_server(call: Duration) -> Self {
        Self {
            // As in the SDK
            answer_bytes: 16 * 1024 * 1024,
            // Twice a table of ten thousand rows and ten columns
            answer_values: 200_000,
            // Several times what a model writes in one answer
            request_bytes: 1024 * 1024,
            // `npx` loads the package when it is first used
            start: Duration::from_secs(60),
            call,
            // With a second for the kill, both ends stay within what the kernel
            // allows: ten seconds to stop, and five after an interrupt
            leave: Duration::from_secs(2),
            wind_down: Duration::from_secs(1),
        }
    }
}

#[derive(Debug)]
pub(crate) struct CallFailure {
    /// Whole, with the server's own words in it. Others get what is `said`.
    message: String,
    /// The caller's own cancellation ended it
    pub interrupted: bool,
    /// The server got some of the call, and nothing says that it did not run
    pub may_have_run: bool,
    /// The server answered with an error of the protocol: it says no
    pub refused: bool,
    /// The connection is gone with it. Otherwise the server has answered, or
    /// was never asked, and can be called again.
    pub connection_ended: bool,
}

impl CallFailure {
    pub fn before(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            interrupted: false,
            may_have_run: false,
            refused: false,
            connection_ended: false,
        }
    }

    pub fn after(message: impl Into<String>) -> Self {
        Self {
            may_have_run: true,
            ..Self::before(message)
        }
    }

    /// What happened, without what the variables held, and no longer than a
    /// person reads. In this order: half a value is not recognized.
    pub fn said(&self, secrets: &Secrets) -> String {
        let said = secrets.cover(&self.message);
        said.chars().take(MAX_MESSAGE_CHARS).collect()
    }

    fn interrupted(self) -> Self {
        Self {
            interrupted: true,
            ..self
        }
    }

    fn and(mut self, also: Option<String>) -> Self {
        if let Some(also) = also {
            self.message = format!("{}; {also}", self.message);
        }
        self
    }
}

pub(crate) struct Connection {
    /// Gone once the connection has ended. A stream that lost an answer is not
    /// used again.
    session: Option<Session>,
    limits: Limits,
}

struct Session {
    service: RunningService<RoleClient, ClientConfig>,
    runtime: Runtime,
    server: Far,
    state: Arc<State>,
}

/// What there is of the server on this side.
enum Far {
    Process(ServerProcess),
    Remote(http::Remote),
}

impl Far {
    /// Ready when a server on this machine has exited.
    async fn gone(&mut self) {
        match self {
            Self::Process(server) => server.gone().await,
            Self::Remote(_) => std::future::pending().await,
        }
    }

    /// Whether a server on this machine has exited.
    fn has_left(&mut self) -> bool {
        match self {
            Self::Process(server) => server.has_left(),
            Self::Remote(_) => false,
        }
    }

    /// How long it has for its end. With no time a process is killed here.
    fn allow(&mut self, time: Duration) {
        if let Self::Process(server) = self {
            server.allow(time);
        }
    }

    /// Ends it, once the SDK's side of the connection is gone. The result says
    /// what could not be ended.
    fn end(self, runtime: Runtime, time: Duration) -> Option<String> {
        match self {
            Self::Process(mut server) => {
                // It closes the server's input, and then the server leaves
                drop(runtime);
                server.end()
            }
            Self::Remote(remote) => {
                runtime.block_on(remote.end(time));
                // Looking up a name cannot be called off, and is not waited for
                runtime.shutdown_background();
                None
            }
        }
    }
}

/// How a server is reached, with everything filled in.
pub(crate) enum Endpoint {
    Process {
        command: Command,
        /// All that the server gets
        environment: Vec<(String, OsString)>,
    },
    Remote(Address),
}

/// Why there is no connection, and what that says about the server.
struct NotOpen {
    failure: CallFailure,
    sign: Sign,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sign {
    /// It answered with something only the later protocol has
    Stateless,
    /// It answered in another way, or left
    Refused,
    /// It said nothing for as long as it was given
    Silent,
    /// It was not asked, or not for as long as it should have been, or what is
    /// wrong has nothing to do with the protocol
    Unasked,
}

impl NotOpen {
    fn new(sign: Sign, message: impl AsRef<str>) -> Self {
        let failure = CallFailure::before(message.as_ref());
        Self { failure, sign }
    }

    fn interrupted(message: &str) -> Self {
        let failure = CallFailure::before(message).interrupted();
        let sign = Sign::Unasked;
        Self { failure, sign }
    }
}

impl Connection {
    /// Start the server and agree on the protocol. It gets this environment and
    /// nothing else: not ours, and not what the command may carry.
    pub fn open(
        command: Command,
        environment: impl IntoIterator<Item = (impl AsRef<OsStr>, impl AsRef<OsStr>)>,
        era: Era,
        limits: Limits,
        cancel: &CancellationToken,
    ) -> Result<Self, CallFailure> {
        let environment = environment.into_iter();
        let environment = environment.map(|(name, value)| {
            let name = name.as_ref().to_string_lossy().into_owned();
            (name, value.as_ref().to_owned())
        });
        let server = Endpoint::Process {
            command,
            environment: environment.collect(),
        };
        Self::to(server, era, limits, cancel)
    }

    /// Connect to a server wherever it is.
    pub fn to(
        server: Endpoint,
        era: Era,
        limits: Limits,
        cancel: &CancellationToken,
    ) -> Result<Self, CallFailure> {
        Self::attempt(server, era, limits, cancel).map_err(|not| not.failure)
    }

    fn attempt(
        server: Endpoint,
        era: Era,
        limits: Limits,
        cancel: &CancellationToken,
    ) -> Result<Self, NotOpen> {
        if cancel.is_cancelled() {
            return Err(NotOpen::interrupted(
                "interrupted before the server started",
            ));
        }
        let (missing, broken) = match &server {
            Endpoint::Process { .. } => ("start", "start as an MCP server"),
            Endpoint::Remote(_) => ("answer", "let Lattice connect"),
        };
        let failed = |error: std::io::Error| {
            NotOpen::new(
                Sign::Unasked,
                format!("the server cannot be started: {error}"),
            )
        };
        // One thread of its own, so that the server is also heard between calls
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("mcp")
            .enable_all()
            .build()
            .map_err(failed)?;
        let (mut server, way, state) = match server {
            Endpoint::Process {
                mut command,
                environment,
            } => {
                command.env_clear().envs(environment);
                let (server, output, input) =
                    ServerProcess::start(command, limits.leave).map_err(failed)?;
                let _inside = runtime.enter();
                let (transport, state) =
                    Transport::new(output, input, era, &limits).map_err(failed)?;
                (Far::Process(server), Way::Process(transport), state)
            }
            Endpoint::Remote(address) => {
                let _inside = runtime.enter();
                let made = HttpTransport::new(address, era, &limits);
                let (transport, remote, state) =
                    made.map_err(|error| NotOpen::new(Sign::Unasked, error))?;
                (Far::Remote(remote), Way::Remote(transport), state)
            }
        };
        let agreed = runtime.block_on(async {
            tokio::select! {
                // What ends the wait comes first. A server that talks without
                // a pause must not keep it from being looked at.
                biased;
                () = cancel.cancelled() => {
                    Err(NotOpen::interrupted("interrupted while the server started"))
                }
                () = tokio::time::sleep(limits.start) => {
                    let message = format!("the server did not {missing} within {:?}", limits.start);
                    Err(NotOpen::new(Sign::Silent, message))
                }
                () = server.gone() => {
                    Err(NotOpen::new(Sign::Refused, "the server exited while it started"))
                }
                agreed = agree(way, era) => agreed.map_err(|(error, sign)| {
                    let (reason, sign) = state.ended().unwrap_or((&error, sign));
                    let message = format!("the server did not {broken}: {reason}");
                    NotOpen::new(sign, message)
                }),
            }
        });
        match agreed {
            Ok(service) => Ok(Self {
                session: Some(Session {
                    service,
                    runtime,
                    server,
                    state,
                }),
                limits,
            }),
            Err(NotOpen { failure, sign }) => {
                server.allow(limits.wind_down);
                let failure = failure.and(server.end(runtime, limits.wind_down));
                Err(NotOpen { failure, sign })
            }
        }
    }

    pub fn about(&self) -> About {
        let session = self.session.as_ref();
        let Some(info) = session.and_then(|session| session.service.peer().peer_info()) else {
            return About::default();
        };
        let own = info.server_info.as_ref();
        About {
            protocol: info.protocol_version.to_string(),
            name: own.map(|own| format!("{} {}", own.name, own.version)),
            instructions: info.instructions.clone(),
        }
    }

    /// Whether the server wants to see marked parameters in headers.
    pub fn marks(&self) -> bool {
        let session = self.session.as_ref();
        session.is_some_and(|session| match &session.server {
            Far::Process(_) => false,
            Far::Remote(remote) => remote.era == Era::Stateless,
        })
    }

    /// Every tool the server has, from all pages of its list, in no more time
    /// than it has to start. A list that is refused or too long leaves the
    /// connection as it was.
    pub fn list_tools(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<Vec<ListedTool>, CallFailure> {
        self.in_session(cancel, |session, limits| session.list_tools(limits, cancel))
    }

    /// Call one tool and wait for its answer, as the server gave it: whether it
    /// can be read is for whoever uses it, because the tool has run by then. An
    /// answer that reports an error of the tool is an answer.
    pub fn call(
        &mut self,
        tool: &str,
        arguments: JsonObject,
        cancel: &CancellationToken,
    ) -> Result<Value, CallFailure> {
        let params = CallToolRequestParams::new(tool.to_owned()).with_arguments(arguments);
        let request = ClientRequest::CallToolRequest(CallToolRequest::new(params));
        self.in_session(cancel, |session, limits| {
            session.ask(request, limits.call, limits, cancel)
        })
    }

    fn in_session<T>(
        &mut self,
        cancel: &CancellationToken,
        work: impl FnOnce(&mut Session, &Limits) -> Result<T, NoAnswer>,
    ) -> Result<T, CallFailure> {
        if cancel.is_cancelled() {
            return Err(CallFailure::before("interrupted before the call was sent").interrupted());
        }
        let mut session = self.session.take().ok_or_else(|| CallFailure {
            connection_ended: true,
            ..CallFailure::before("the connection to the server has ended")
        })?;
        match work(&mut session, &self.limits) {
            Ok(answer) => {
                self.session = Some(session);
                Ok(answer)
            }
            Err(NoAnswer::Settled(failure)) => {
                self.session = Some(session);
                Err(failure)
            }
            Err(NoAnswer::Lost(failure)) => {
                let state = session.state.clone();
                let left = session.end(self.limits.wind_down);
                // Only now nothing more of the call can go out
                let may_have_run = state.begun();
                Err(CallFailure {
                    may_have_run,
                    connection_ended: true,
                    ..failure.and(left)
                })
            }
        }
    }
}

/// An idle server gets the time to leave by itself.
impl Drop for Connection {
    fn drop(&mut self) {
        let session = self.session.take();
        if let Some(left) = session.and_then(|session| session.end(self.limits.leave)) {
            // Nobody is left to give it to
            eprintln!("{left}");
        }
    }
}

/// Why there is no answer to use, and with it whether the connection is still
/// good.
enum NoAnswer {
    /// The request is settled
    Settled(CallFailure),
    /// An answer may still be on its way, or nobody is there to give one
    Lost(CallFailure),
}

impl Session {
    /// One request and its answer, as the server gave it.
    fn ask(
        &mut self,
        request: ClientRequest,
        time: Duration,
        limits: &Limits,
        cancel: &CancellationToken,
    ) -> Result<Value, NoAnswer> {
        self.state.nothing_begun();
        if self.server.has_left() {
            let message = "the server has exited";
            return Err(NoAnswer::Lost(CallFailure::before(message)));
        }
        let (service, server) = (&self.service, &mut self.server);
        let answer = self
            .runtime
            .block_on(answer(service, server, request, time, limits, cancel))
            .map_err(NoAnswer::Lost)?;
        understood(answer, &self.state)
    }

    fn list_tools(
        &mut self,
        limits: &Limits,
        cancel: &CancellationToken,
    ) -> Result<Vec<ListedTool>, NoAnswer> {
        let no_list = |why: String| Err(NoAnswer::Settled(CallFailure::before(why)));
        let until = Instant::now() + limits.start;
        let mut tools: Vec<ListedTool> = Vec::new();
        let mut bytes = 0;
        let mut values = 0;
        let mut cursor = None;
        for _ in 0..MOST_PAGES {
            let page = PaginatedRequestParams::default().with_cursor(cursor);
            let request = ClientRequest::ListToolsRequest(ListToolsRequest::with_param(page));
            let time = until.saturating_duration_since(Instant::now());
            let mut answer = self.ask(request, time, limits, cancel)?;
            let Some(Value::Array(page)) = answer.get_mut("tools").map(Value::take) else {
                return no_list("the server's answer is not a list of tools".into());
            };
            if tools.len() + page.len() > MOST_TOOLS {
                return no_list(format!("the server has more than {MOST_TOOLS} tools"));
            }
            for tool in page {
                bytes += tool.to_string().len();
                values += count(&tool);
                tools.push(ListedTool(tool));
            }
            let most = limits.answer_bytes;
            if bytes > most {
                return no_list(format!("the server's tools take more than {most} bytes"));
            }
            // Each page can be within the limit for an answer
            let most = limits.answer_values;
            if values > most {
                return no_list(format!("the server's tools have more than {most} values"));
            }
            cursor = match &answer["nextCursor"] {
                Value::String(next) if !next.is_empty() => Some(next.clone()),
                _ => {
                    if let Far::Remote(remote) = &self.server {
                        remote.listed(&tools);
                    }
                    return Ok(tools);
                }
            };
        }
        no_list(format!(
            "the server's list of tools has more than {MOST_PAGES} pages"
        ))
    }

    /// Ends the server and says what of it could not be ended.
    fn end(mut self, time: Duration) -> Option<String> {
        self.server.allow(time);
        drop(self.service);
        self.server.end(self.runtime, time)
    }
}

enum Way {
    Process(Transport),
    Remote(HttpTransport),
}

/// What a protocol wants before the first request: the greeting, or a question
/// that finds out which versions the server has.
async fn agree(
    way: Way,
    era: Era,
) -> Result<RunningService<RoleClient, ClientConfig>, (String, Sign)> {
    let client = ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new("Lattice", env!("CARGO_PKG_VERSION")),
    )
    .with_protocol_version(ProtocolVersion::V_2025_06_18);
    let lifecycle = match era {
        Era::Greeting => ClientLifecycleMode::Initialize,
        Era::Stateless => ClientLifecycleMode::Discover {
            preferred_versions: vec![ProtocolVersion::V_2026_07_28],
        },
    };
    let agreed = match way {
        Way::Process(way) => serve_client_with_lifecycle(client, way, lifecycle).await,
        Way::Remote(way) => serve_client_with_lifecycle(client, way, lifecycle).await,
    };
    agreed.map_err(|error| (error.to_string(), sign_of(&error)))
}

fn sign_of(error: &ClientInitializeError) -> Sign {
    match error {
        // It can know the later way to ask, and only the earlier versions
        ClientInitializeError::NoCompatibleProtocolVersion {
            server_supported, ..
        } if server_supported.iter().any(era::has_a_greeting) => Sign::Refused,
        ClientInitializeError::NoCompatibleProtocolVersion { .. } => Sign::Stateless,
        ClientInitializeError::JsonRpcError(error) if era::is_later_error(error.code.0) => {
            Sign::Stateless
        }
        _ => Sign::Refused,
    }
}

/// What the SDK makes of the answer, or why it is not waited for any longer.
///
/// Not the SDK's own `call_tool`: that one sends a call again when the server
/// asks for more input. Its `call_tool_once` does not, but leaves the notice of
/// a cancellation in a queue, which is lost when the connection ends next.
async fn answer(
    service: &RunningService<RoleClient, ClientConfig>,
    server: &mut Far,
    request: ClientRequest,
    time: Duration,
    limits: &Limits,
    cancel: &CancellationToken,
) -> Result<Result<ServerResult, ServiceError>, CallFailure> {
    let sending = service
        .peer()
        .send_cancellable_request(request, PeerRequestOptions::no_options());
    let mut sent = match sending.await {
        Ok(sent) => sent,
        Err(error) => return Ok(Err(error)),
    };
    let failure = tokio::select! {
        // As for the greeting
        biased;
        () = cancel.cancelled() => {
            CallFailure::after("interrupted before the server had answered the call").interrupted()
        }
        () = tokio::time::sleep(time) => {
            CallFailure::after(format!("the server did not answer within {time:?}"))
        }
        () = server.gone() => {
            return Err(CallFailure::after("the server exited without an answer"));
        }
        answer = &mut sent.rx => {
            return Ok(answer.unwrap_or(Err(ServiceError::TransportClosed)));
        }
    };
    // A server that gets time to wind down is told first, and one that stopped
    // reading cannot hold that up. Without such time the notice is only handed
    // over, and may come too late.
    let notice = sent.cancel(Some(failure.message.clone()));
    let _ = tokio::time::timeout(limits.wind_down, notice).await;
    Err(failure)
}

fn understood(
    answer: Result<ServerResult, ServiceError>,
    state: &State,
) -> Result<Value, NoAnswer> {
    let error = match answer {
        // The reader passes on every answer in this form
        Ok(ServerResult::CustomResult(result)) => return complete(result.0),
        Ok(_) => return Err(not_a_result("it answers something else")),
        Err(error) => error,
    };
    Err(match &error {
        ServiceError::McpError(error) => {
            let message = format!("the server refused the call: {}", error.message);
            NoAnswer::Settled(CallFailure {
                refused: true,
                ..CallFailure::after(message)
            })
        }
        ServiceError::TransportSend(reason) => match reason.error.downcast_ref() {
            Some(held_back @ SendError::HeldBack(_)) => {
                NoAnswer::Settled(CallFailure::before(held_back.to_string()))
            }
            _ => {
                let message = format!("the call could not be written to the server: {error}");
                NoAnswer::Lost(CallFailure::after(message))
            }
        },
        ServiceError::TransportClosed => {
            let message = state.ended().map_or_else(
                || "the server closed the connection without an answer".to_owned(),
                |(reason, _)| format!("the connection to the server is broken: {reason}"),
            );
            NoAnswer::Lost(CallFailure::after(message))
        }
        _ => NoAnswer::Lost(CallFailure::after(error.to_string())),
    })
}

/// The later protocol says of a result what kind it is. Without that word it is
/// a complete one, and a kind that is not known here is not a result.
fn complete(result: Value) -> Result<Value, NoAnswer> {
    match &result["resultType"] {
        Value::Null if result.is_object() => Ok(result),
        Value::String(kind) if kind == "complete" => Ok(result),
        Value::String(kind) if kind == "input_required" => {
            let message = "the server wants to ask something before it goes on, which Lattice \
                           does not support";
            Err(NoAnswer::Settled(CallFailure::after(message)))
        }
        _ => Err(not_a_result("it is of a kind that is not known here")),
    }
}

/// Itself and all that are in it.
fn count(value: &Value) -> usize {
    1 + match value {
        Value::Array(items) => items.iter().map(count).sum(),
        Value::Object(fields) => fields.values().map(count).sum(),
        _ => 0,
    }
}

fn not_a_result(why: &str) -> NoAnswer {
    let message = format!("the server's answer is not a result: {why}");
    NoAnswer::Settled(CallFailure::after(message))
}
