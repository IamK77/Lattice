//! A connection to a server that speaks the Model Context Protocol and runs as
//! a local process. The messages and the greeting are the official SDK's. Here
//! is what a tool call needs around them: a deadline, limits on what a server
//! can make us hold, and an end for the server and what it started.
//!
//! A call goes out once. If it was sent and no answer came, it may have
//! happened, and only the caller can find out. Nothing here sends it again.

mod incoming;
mod process;
#[cfg(all(test, unix))]
mod tests;
mod transport;

use std::ffi::OsStr;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use rmcp::model::{
    CallToolRequest, CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig,
    ClientRequest, Implementation, JsonObject, ProtocolVersion, ServerResult,
};
use rmcp::service::{
    serve_client_with_lifecycle, ClientLifecycleMode, PeerRequestOptions, RunningService,
    ServiceError,
};
use rmcp::RoleClient;
use tokio::runtime::{Builder, Runtime};
use tokio_util::sync::CancellationToken;

use process::ServerProcess;
use transport::{SendError, State, Transport};

/// Errors carry text from the server, which has no length of its own.
const MAX_MESSAGE_CHARS: usize = 2_048;

/// What a server is allowed. Each user of a connection sets its own.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    /// The longest message taken from the server, in bytes with its line end
    pub answer_bytes: usize,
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

#[derive(Debug)]
pub(crate) struct CallFailure {
    pub message: String,
    /// The caller's own cancellation ended it
    pub interrupted: bool,
    /// The server got some of the call, and nothing says that it did not run
    pub may_have_run: bool,
}

impl CallFailure {
    fn before(message: impl AsRef<str>) -> Self {
        Self {
            message: message.as_ref().chars().take(MAX_MESSAGE_CHARS).collect(),
            interrupted: false,
            may_have_run: false,
        }
    }

    fn after(message: impl AsRef<str>) -> Self {
        Self {
            may_have_run: true,
            ..Self::before(message)
        }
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

/// Dropping it ends the connection, and the order of the fields is the order of
/// that end: the runtime closes the server's input, and then the server leaves.
struct Session {
    service: RunningService<RoleClient, ClientConfig>,
    runtime: Runtime,
    server: ServerProcess,
    state: Arc<State>,
}

impl Connection {
    /// Start the server and agree on the protocol. It gets this environment and
    /// nothing else: not ours, and not what the command may carry.
    pub fn open(
        mut command: Command,
        environment: impl IntoIterator<Item = (impl AsRef<OsStr>, impl AsRef<OsStr>)>,
        limits: Limits,
        cancel: &CancellationToken,
    ) -> Result<Self, CallFailure> {
        if cancel.is_cancelled() {
            return Err(CallFailure::before("interrupted before the server started").interrupted());
        }
        command.env_clear().envs(environment);
        let failed = |error: std::io::Error| {
            CallFailure::before(format!("the server cannot be started: {error}"))
        };
        // One thread of its own, so that the server is also heard between calls
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("mcp")
            .enable_all()
            .build()
            .map_err(failed)?;
        let (mut server, output, input) =
            ServerProcess::start(command, limits.leave).map_err(failed)?;
        let (transport, state) = {
            let _inside = runtime.enter();
            Transport::new(output, input, &limits).map_err(failed)?
        };
        let greeted = runtime.block_on(async {
            tokio::select! {
                // What ends the wait comes first. A server that talks without
                // a pause must not keep it from being looked at.
                biased;
                () = cancel.cancelled() => {
                    Err(CallFailure::before("interrupted while the server started").interrupted())
                }
                () = tokio::time::sleep(limits.start) => Err(CallFailure::before(format!(
                    "the server did not start within {:?}", limits.start
                ))),
                () = server.gone() => Err(CallFailure::before("the server exited while it started")),
                greeted = greet(transport) => greeted.map_err(|error| {
                    let reason = state.ended().unwrap_or(&error);
                    CallFailure::before(format!("the server did not start as an MCP server: {reason}"))
                }),
            }
        });
        match greeted {
            Ok(service) => Ok(Self {
                session: Some(Session {
                    service,
                    runtime,
                    server,
                    state,
                }),
                limits,
            }),
            Err(failure) => {
                server.allow(limits.wind_down);
                // In this order, as for a session
                drop(runtime);
                Err(failure.and(server.end()))
            }
        }
    }

    /// Call one tool and wait for its answer. An answer that reports an error of
    /// the tool is an answer.
    pub fn call(
        &mut self,
        tool: &str,
        arguments: JsonObject,
        cancel: &CancellationToken,
    ) -> Result<CallToolResult, CallFailure> {
        if cancel.is_cancelled() {
            return Err(CallFailure::before("interrupted before the call was sent").interrupted());
        }
        let mut session = self
            .session
            .take()
            .ok_or_else(|| CallFailure::before("the connection to the server has ended"))?;
        match session.ask(tool, arguments, &self.limits, cancel) {
            Ok(result) => {
                self.session = Some(session);
                Ok(result)
            }
            Err(NoResult::Answered(failure)) => {
                self.session = Some(session);
                Err(failure)
            }
            Err(NoResult::Lost(failure)) => {
                let state = session.state.clone();
                let left = session.end(self.limits.wind_down);
                // Only now nothing more of the call can go out
                let may_have_run = state.begun();
                Err(CallFailure {
                    may_have_run,
                    ..failure.and(left)
                })
            }
        }
    }
}

/// Why there is no result, and with it whether the connection is still good.
enum NoResult {
    /// The call is settled
    Answered(CallFailure),
    /// An answer may still be on its way, or nobody is there to give one
    Lost(CallFailure),
}

impl Session {
    fn ask(
        &mut self,
        tool: &str,
        arguments: JsonObject,
        limits: &Limits,
        cancel: &CancellationToken,
    ) -> Result<CallToolResult, NoResult> {
        self.state.nothing_begun();
        if self.server.has_left() {
            let message = "the server has exited";
            return Err(NoResult::Lost(CallFailure::before(message)));
        }
        let (service, server) = (&self.service, &mut self.server);
        let answer = self
            .runtime
            .block_on(answer(service, server, tool, arguments, limits, cancel))
            .map_err(NoResult::Lost)?;
        understood(answer, &self.state)
    }

    /// Ends the server and says what of it could not be ended.
    fn end(mut self, time: Duration) -> Option<String> {
        self.server.allow(time);
        drop(self.service);
        drop(self.runtime);
        self.server.end()
    }
}

/// The greeting of the protocol before 2026-07-28.
async fn greet(transport: Transport) -> Result<RunningService<RoleClient, ClientConfig>, String> {
    let client = ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new("Lattice", env!("CARGO_PKG_VERSION")),
    )
    .with_protocol_version(ProtocolVersion::V_2025_06_18);
    serve_client_with_lifecycle(client, transport, ClientLifecycleMode::Initialize)
        .await
        .map_err(|error| error.to_string())
}

/// What the SDK makes of the answer, or why it is not waited for any longer.
///
/// Not the SDK's own `call_tool`: that one sends a call again when the server
/// asks for more input. Its `call_tool_once` does not, but leaves the notice of
/// a cancellation in a queue, which is lost when the connection ends next.
async fn answer(
    service: &RunningService<RoleClient, ClientConfig>,
    server: &mut ServerProcess,
    tool: &str,
    arguments: JsonObject,
    limits: &Limits,
    cancel: &CancellationToken,
) -> Result<Result<ServerResult, ServiceError>, CallFailure> {
    let params = CallToolRequestParams::new(tool.to_owned()).with_arguments(arguments);
    let request = ClientRequest::CallToolRequest(CallToolRequest::new(params));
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
        () = tokio::time::sleep(limits.call) => {
            CallFailure::after(format!("the server did not answer within {:?}", limits.call))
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
) -> Result<CallToolResult, NoResult> {
    let error = match answer {
        Ok(ServerResult::CallToolResult(result)) => return Ok(result),
        Ok(ServerResult::EmptyResult(_)) => return Ok(CallToolResult::default()),
        Ok(_) => {
            let message = "the server answered with something that is not the result of a tool";
            return Err(NoResult::Answered(CallFailure::after(message)));
        }
        Err(error) => error,
    };
    Err(match &error {
        ServiceError::McpError(error) => {
            let message = format!("the server refused the call: {}", error.message);
            NoResult::Answered(CallFailure::after(message))
        }
        ServiceError::TransportSend(reason) => match reason.error.downcast_ref() {
            Some(held_back @ SendError::TooLong { .. }) => {
                NoResult::Answered(CallFailure::before(held_back.to_string()))
            }
            _ => {
                let message = format!("the call could not be written to the server: {error}");
                NoResult::Lost(CallFailure::after(message))
            }
        },
        ServiceError::TransportClosed => {
            let message = state.ended().map_or_else(
                || "the server closed the connection without an answer".to_owned(),
                |reason| format!("the connection to the server is broken: {reason}"),
            );
            NoResult::Lost(CallFailure::after(message))
        }
        _ => NoResult::Lost(CallFailure::after(error.to_string())),
    })
}
