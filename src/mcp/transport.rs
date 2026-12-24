//! The way to the server and back. One task reads and one writes, for as long
//! as the connection lasts.
//!
//! The SDK has a transport of its own for this. It starts a task for everything
//! the server says without being asked, however much that is, answers what is
//! no message with an error, and lets two writes overtake each other.

use std::fmt;
use std::future::Future;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use rmcp::model::{
    ClientJsonRpcMessage, ClientRequest, ClientResult, ErrorCode, ErrorData, JsonRpcMessage,
    RequestId, ServerJsonRpcMessage,
};
use rmcp::RoleClient;
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot};

use super::incoming::{understand, Asked, Line, Lines};
use super::{Era, Limits, Sign};

/// How many replies may wait to be written. A server can ask faster than it
/// reads, and what it asks beyond that gets none.
const REPLIES: usize = 16;

/// More than is ever under way: the greeting is two messages, and a call with
/// its cancellation two more.
const QUEUE: usize = REPLIES + 8;

pub(super) struct Transport {
    queue: mpsc::Sender<Outgoing>,
    answers: mpsc::Receiver<ServerJsonRpcMessage>,
    request_bytes: usize,
    state: Arc<State>,
}

/// What the tasks and the connection tell each other.
#[derive(Default)]
pub(super) struct State {
    /// The request that has no answer yet
    asked: Mutex<Option<Asked>>,
    /// Some of the latest request has reached the server
    begun: AtomicBool,
    /// Replies to the server that are not written yet
    replying: AtomicUsize,
    /// Why nothing more is read, unless the server closed its output, and what
    /// that says about the server
    ended: OnceLock<(String, Sign)>,
}

impl State {
    /// Before a request, so that [`State::begun`] is about that one.
    pub fn nothing_begun(&self) {
        self.begun.store(false, Ordering::SeqCst);
    }

    /// Whether the server may have seen the request. Final once the tasks have
    /// ended: until then it can still go out.
    pub fn begun(&self) -> bool {
        self.begun.load(Ordering::SeqCst)
    }

    pub fn begin(&self) {
        self.begun.store(true, Ordering::SeqCst);
    }

    pub fn ended(&self) -> Option<(&str, Sign)> {
        self.ended
            .get()
            .map(|(reason, sign)| (reason.as_str(), *sign))
    }

    pub fn end(&self, reason: String, sign: Sign) {
        let _ = self.ended.set((reason, sign));
    }

    pub fn ask(&self, asked: Asked) {
        *self.asked.lock().expect("no panic while held") = Some(asked);
    }

    /// The latest request, answered or not.
    pub fn asked(&self) -> Asked {
        let asked = self.asked.lock().expect("no panic while held");
        asked.clone().expect("a request is on its way")
    }
}

struct Outgoing {
    json: Vec<u8>,
    kind: Kind,
    written: oneshot::Sender<io::Result<()>>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Request,
    Notification,
    Reply,
}

#[derive(Debug)]
pub(super) enum SendError {
    /// Held back here, and why. Nothing of the message reached the server.
    HeldBack(String),
    Io(io::Error),
}

impl SendError {
    pub fn too_long(limit: usize) -> Self {
        Self::HeldBack(format!(
            "the message is longer than {limit} bytes and was not sent"
        ))
    }
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HeldBack(reason) => reason.fmt(f),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for SendError {}

impl Transport {
    /// Requires an entered Tokio runtime.
    pub fn new(
        output: std::process::ChildStdout,
        input: std::process::ChildStdin,
        era: Era,
        limits: &Limits,
    ) -> io::Result<(Self, Arc<State>)> {
        let output = Lines::new(ChildStdout::from_std(output)?, limits.answer_bytes);
        let input = ChildStdin::from_std(input)?;
        let state = Arc::new(State::default());
        let (queue, queued) = mpsc::channel(QUEUE);
        let (found, answers) = mpsc::channel(1);
        tokio::spawn(write(input, queued, state.clone()));
        let transport = Self {
            queue,
            answers,
            request_bytes: limits.request_bytes,
            state: state.clone(),
        };
        let replies = Replies {
            queue: transport.queue.clone(),
            request_bytes: transport.request_bytes,
            state: state.clone(),
            // The later protocol has no questions, and forbids an answer to one
            wanted: era == Era::Greeting,
        };
        tokio::spawn(read(output, limits.answer_values, found, replies));
        Ok((transport, state))
    }
}

impl rmcp::transport::Transport<RoleClient> for Transport {
    type Error = SendError;

    /// Queued before this returns, so messages go out in the order they were
    /// made in, whichever of them is waited for first.
    fn send(
        &mut self,
        message: ClientJsonRpcMessage,
    ) -> impl Future<Output = Result<(), SendError>> + Send + 'static {
        let kind = match asked_by(&message) {
            Some(asked) => {
                self.state.ask(asked);
                Kind::Request
            }
            None => Kind::Notification,
        };
        let queued = enqueue(&self.queue, &message, kind, self.request_bytes);
        async move {
            let gone = || io::Error::from(io::ErrorKind::BrokenPipe);
            let written = queued?.await.unwrap_or_else(|_| Err(gone()));
            written.map_err(SendError::Io)
        }
    }

    async fn receive(&mut self) -> Option<ServerJsonRpcMessage> {
        self.answers.recv().await
    }

    async fn close(&mut self) -> Result<(), SendError> {
        Ok(())
    }
}

pub(super) fn asked_by(message: &ClientJsonRpcMessage) -> Option<Asked> {
    let JsonRpcMessage::Request(request) = message else {
        return None;
    };
    Some(Asked {
        id: request.id.clone(),
        greeting: matches!(
            request.request,
            ClientRequest::InitializeRequest(_) | ClientRequest::DiscoverRequest(_)
        ),
    })
}

fn enqueue(
    queue: &mpsc::Sender<Outgoing>,
    message: &ClientJsonRpcMessage,
    kind: Kind,
    limit: usize,
) -> Result<oneshot::Receiver<io::Result<()>>, SendError> {
    let json = without_progress_token(message).and_then(|json| serde_json::to_vec(&json));
    let mut json = json.map_err(|error| SendError::Io(io::Error::other(error)))?;
    json.push(b'\n');
    if json.len() > limit {
        return Err(SendError::too_long(limit));
    }
    let (written, wait) = oneshot::channel();
    let outgoing = Outgoing {
        json,
        kind,
        written,
    };
    let full = |_| SendError::Io(io::Error::from(io::ErrorKind::WouldBlock));
    queue.try_send(outgoing).map_err(full)?;
    Ok(wait)
}

/// The SDK asks for progress on every request, and nobody here listens to it.
pub(super) fn without_progress_token(message: &ClientJsonRpcMessage) -> serde_json::Result<Value> {
    let mut json = serde_json::to_value(message)?;
    if let Some(params) = json.get_mut("params").and_then(Value::as_object_mut) {
        if let Some(meta) = params.get_mut("_meta").and_then(Value::as_object_mut) {
            meta.remove("progressToken");
            if meta.is_empty() {
                params.remove("_meta");
            }
        }
    }
    Ok(json)
}

async fn write(mut input: ChildStdin, mut queued: mpsc::Receiver<Outgoing>, state: Arc<State>) {
    while let Some(outgoing) = queued.recv().await {
        let mut rest = &outgoing.json[..];
        let written = loop {
            if rest.is_empty() {
                break Ok(());
            }
            match input.write(rest).await {
                Ok(0) => break Err(io::ErrorKind::WriteZero.into()),
                Ok(bytes) => {
                    if outgoing.kind == Kind::Request {
                        state.begin();
                    }
                    rest = &rest[bytes..];
                }
                Err(error) => break Err(error),
            }
        };
        if outgoing.kind == Kind::Reply {
            state.replying.fetch_sub(1, Ordering::SeqCst);
        }
        let _ = outgoing.written.send(written);
    }
}

async fn read(
    mut output: Lines<ChildStdout>,
    most_values: usize,
    found: mpsc::Sender<ServerJsonRpcMessage>,
    replies: Replies,
) {
    let state = &replies.state;
    let ended = loop {
        let line = match output.next().await {
            Ok(Some(line)) => line,
            Ok(None) => return,
            Err(reason) => break reason,
        };
        let asked = state.asked.lock().expect("no panic while held").clone();
        match understand(line, asked.as_ref(), most_values) {
            Ok(Line::Answer(answer)) => {
                *state.asked.lock().expect("no panic while held") = None;
                if found.send(*answer).await.is_err() {
                    return;
                }
            }
            Ok(Line::Question { id, method }) => replies.reply(id, &method),
            Ok(Line::Other) => {}
            Err(reason) => break format!("its answer cannot be read: {reason}"),
        }
    };
    state.end(ended, Sign::Refused);
}

/// Lattice offers a server nothing but to be there.
pub(super) fn reply_to(id: RequestId, method: &str) -> ClientJsonRpcMessage {
    match method {
        "ping" => JsonRpcMessage::response(ClientResult::empty(()), id),
        _ => {
            let message = "Method not found";
            let error = ErrorData::new(ErrorCode::METHOD_NOT_FOUND, message, None);
            JsonRpcMessage::error(error, Some(id))
        }
    }
}

struct Replies {
    queue: mpsc::Sender<Outgoing>,
    request_bytes: usize,
    state: Arc<State>,
    wanted: bool,
}

impl Replies {
    fn reply(&self, id: RequestId, method: &str) {
        let replying = &self.state.replying;
        // Only the reader adds to it, one line after the other
        if !self.wanted || replying.load(Ordering::SeqCst) >= REPLIES {
            return;
        }
        replying.fetch_add(1, Ordering::SeqCst);
        let reply = reply_to(id, method);
        if enqueue(&self.queue, &reply, Kind::Reply, self.request_bytes).is_err() {
            replying.fetch_sub(1, Ordering::SeqCst);
        }
    }
}
