//! A server that is reached over HTTP. Every message is a POST of its own, and
//! the answer to a request is the body of the response: one JSON object, or a
//! stream of events with the answer as one of them.
//!
//! One task sends the messages in the order they were made in. A request is
//! sent once, whatever happens to it. Redirects are not followed, so what is in
//! the headers goes to the address that the person confirmed and to no other.

use std::future::Future;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::TryStreamExt;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, CONTENT_TYPE, LOCATION};
use reqwest::{Client, RequestBuilder, Response, StatusCode, Url};
use rmcp::model::{ClientJsonRpcMessage, ClientNotification, JsonRpcMessage, ServerJsonRpcMessage};
use rmcp::RoleClient;
use serde::Deserialize;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::io::StreamReader;

use super::era::is_later_error;
use super::headers;
use super::incoming::{understand, Asked, Line, Lines};
use super::transport::{asked_by, reply_to, without_progress_token, SendError, State};
use super::{Era, Limits, ListedTool, Sign};

/// Of a body that is no answer, for the person who reads the error.
const SAID_BYTES: usize = 64 * 1024;

/// For the way to the server, up to where the request can be sent. Whether a
/// call ran is certain when this is what takes too long.
const CONNECT: Duration = Duration::from_secs(30);

/// For work that was called off to stop.
const ABORTED: Duration = Duration::from_secs(1);

/// How many questions of a server are answered while it works on one request.
const REPLIES: usize = 16;

const SESSION: HeaderName = HeaderName::from_static("mcp-session-id");
const VERSION: HeaderName = HeaderName::from_static("mcp-protocol-version");

/// Where a server is, and what it wants to see, ready to be sent.
#[derive(Clone)]
pub struct Address {
    pub url: Url,
    pub headers: HeaderMap,
    /// Whether one of them is there to let Lattice in
    pub token: bool,
}

/// Whether this address leads to this machine, where nobody else can read what
/// goes over the wire.
pub(super) fn is_here(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    let address = host.trim_start_matches('[').trim_end_matches(']');
    host == "localhost" || address.parse().is_ok_and(|ip: IpAddr| ip.is_loopback())
}

pub(super) struct HttpTransport {
    /// Gone once the connection is to end
    queue: mpsc::Sender<Outgoing>,
    answers: mpsc::Receiver<ServerJsonRpcMessage>,
    request_bytes: usize,
    era: Era,
    marked: Arc<Mutex<headers::OfTools>>,
    state: Arc<State>,
}

struct Outgoing {
    json: Vec<u8>,
    kind: Kind,
    sent: oneshot::Sender<()>,
}

enum Kind {
    Request(HeaderMap),
    /// Of the request before it
    Cancellation,
    Notification,
}

/// What of the connection outlives its transport, which the SDK keeps.
pub(super) struct Remote {
    pub era: Era,
    work: JoinHandle<()>,
    marked: Arc<Mutex<headers::OfTools>>,
}

impl Remote {
    /// What the server wants to see of a call beside it depends on the tool.
    pub fn listed(&self, tools: &[ListedTool]) {
        *self.marked.lock().expect("no panic while held") = headers::of_tools(tools);
    }

    /// Waits for the last message, once the transport is gone, and gives it up
    /// after this time. Nothing more is sent then.
    pub async fn end(mut self, time: Duration) {
        if tokio::time::timeout(time, &mut self.work).await.is_err() {
            self.work.abort();
            // It stops where it waits next, which is at once but for a system
            // that holds it up
            let _ = tokio::time::timeout(ABORTED, &mut self.work).await;
        }
    }
}

impl HttpTransport {
    /// Requires an entered Tokio runtime.
    pub fn new(
        address: Address,
        era: Era,
        limits: &Limits,
    ) -> Result<(Self, Remote, Arc<State>), String> {
        let mut client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT)
            // A connection that was kept can be closed at the other end when
            // the next call goes out, and then nobody knows whether it arrived
            .pool_max_idle_per_host(0)
            .user_agent(concat!("Lattice/", env!("CARGO_PKG_VERSION")));
        if is_here(&address.url) {
            // It would send everything somewhere else first
            client = client.no_proxy();
        }
        let client = client.build().map_err(|error| told(&error))?;
        let state = Arc::new(State::default());
        let (queue, queued) = mpsc::channel(4);
        let (found, answers) = mpsc::channel(1);
        let http = Http {
            client,
            address,
            era,
            limits: *limits,
            state: state.clone(),
            session: None,
            version: None,
        };
        let marked = Arc::default();
        let remote = Remote {
            era,
            work: tokio::spawn(http.work(queued, found)),
            marked: Arc::clone(&marked),
        };
        let transport = Self {
            queue,
            answers,
            request_bytes: limits.request_bytes,
            era,
            marked,
            state: state.clone(),
        };
        Ok((transport, remote, state))
    }

    fn enqueue(&self, message: &ClientJsonRpcMessage) -> Result<oneshot::Receiver<()>, SendError> {
        let json = without_progress_token(message)
            .map_err(|error| SendError::HeldBack(error.to_string()))?;
        let kind = match message {
            JsonRpcMessage::Request(_) => {
                let marked = self.marked.lock().expect("no panic while held");
                let headers = match self.era {
                    Era::Stateless => headers::of(&json, &marked).map_err(SendError::HeldBack)?,
                    Era::Greeting => HeaderMap::new(),
                };
                Kind::Request(headers)
            }
            JsonRpcMessage::Notification(note) => match note.notification {
                ClientNotification::CancelledNotification(_) => Kind::Cancellation,
                _ => Kind::Notification,
            },
            _ => Kind::Notification,
        };
        let json = json.to_string().into_bytes();
        if json.len() > self.request_bytes {
            return Err(SendError::too_long(self.request_bytes));
        }
        let (sent, wait) = oneshot::channel();
        let gone = |_| SendError::Io(std::io::ErrorKind::BrokenPipe.into());
        self.queue
            .try_send(Outgoing { json, kind, sent })
            .map_err(gone)?;
        Ok(wait)
    }
}

impl rmcp::transport::Transport<RoleClient> for HttpTransport {
    type Error = SendError;

    /// A request is on its way when this is ready, and a notification has
    /// arrived. What goes wrong with a request ends the connection.
    fn send(
        &mut self,
        message: ClientJsonRpcMessage,
    ) -> impl Future<Output = Result<(), SendError>> + Send + 'static {
        if let Some(asked) = asked_by(&message) {
            self.state.ask(asked);
        }
        let queued = self.enqueue(&message);
        async move {
            let _ = queued?.await;
            Ok(())
        }
    }

    async fn receive(&mut self) -> Option<ServerJsonRpcMessage> {
        self.answers.recv().await
    }

    async fn close(&mut self) -> Result<(), SendError> {
        Ok(())
    }
}

struct Http {
    client: Client,
    address: Address,
    era: Era,
    limits: Limits,
    state: Arc<State>,
    /// What an older server gave out with its greeting: its name for this
    /// connection, and the version that was agreed on
    session: Option<HeaderValue>,
    version: Option<HeaderValue>,
}

/// Why there is no answer.
struct Broken {
    reason: String,
    sign: Sign,
    /// The server has not taken the request on
    refused: bool,
}

impl Broken {
    fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            sign: Sign::Unasked,
            refused: false,
        }
    }

    fn refused(reason: impl Into<String>) -> Self {
        Self {
            refused: true,
            ..Self::new(reason)
        }
    }
}

impl Http {
    async fn work(
        mut self,
        mut queued: mpsc::Receiver<Outgoing>,
        found: mpsc::Sender<ServerJsonRpcMessage>,
    ) {
        while let Some(message) = queued.recv().await {
            let done = match message.kind {
                Kind::Request(headers) => {
                    let _ = message.sent.send(());
                    tokio::select! {
                        biased;
                        next = queued.recv() => {
                            // The request is given up: its response is closed
                            // by now, which is all that a later server needs
                            if let (Some(next), Era::Greeting) = (next, self.era) {
                                let _ = self.post(next.json, HeaderMap::new()).await;
                                let _ = next.sent.send(());
                            }
                            Ok(())
                        }
                        done = self.exchange(message.json, headers, &found) => done,
                    }
                }
                // Of a request that has its answer already
                Kind::Cancellation => Ok(()),
                Kind::Notification => {
                    let done = self.note(message.json).await;
                    let _ = message.sent.send(());
                    done
                }
            };
            if let Err(broken) = done {
                if broken.refused {
                    self.state.nothing_begun();
                }
                self.state.end(broken.reason, broken.sign);
                break;
            }
        }
        drop(found);
        if let Some(session) = self.session.take() {
            let mut leave = self.client.delete(self.address.url.clone());
            leave = leave.headers(self.address.headers.clone());
            if let Some(version) = self.version.take() {
                leave = leave.header(VERSION, version);
            }
            let _ = leave.header(SESSION, session).send().await;
        }
    }

    async fn post(&self, json: Vec<u8>, headers: HeaderMap) -> reqwest::Result<Response> {
        self.request(json, headers).send().await
    }

    fn request(&self, json: Vec<u8>, headers: HeaderMap) -> RequestBuilder {
        let mut request = self
            .client
            .post(self.address.url.clone())
            .headers(self.address.headers.clone())
            .headers(headers)
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json, text/event-stream")
            .body(json);
        for (name, value) in [(SESSION, &self.session), (VERSION, &self.version)] {
            if let Some(value) = value {
                request = request.header(name, value.clone());
            }
        }
        request
    }

    /// One of the protocol's own notifications, which a server has to accept.
    async fn note(&self, json: Vec<u8>) -> Result<(), Broken> {
        let response = self.post(json, HeaderMap::new()).await;
        let response = response.map_err(|error| Broken::new(told(&error)))?;
        match response.status().is_success() {
            true => Ok(()),
            false => Err(self.no(response, None).await),
        }
    }

    async fn exchange(
        &mut self,
        json: Vec<u8>,
        headers: HeaderMap,
        found: &mpsc::Sender<ServerJsonRpcMessage>,
    ) -> Result<(), Broken> {
        let asked = self.state.asked();
        self.state.begin();
        let response = self.post(json, headers).await.map_err(|error| Broken {
            refused: error.is_connect(),
            ..Broken::new(told(&error))
        })?;
        if !response.status().is_success() {
            return match self.answer_in(response, &asked).await {
                Ok(answer) => {
                    let _ = found.send(*answer).await;
                    Ok(())
                }
                Err(broken) => Err(broken),
            };
        }
        if asked.greeting && self.era == Era::Greeting {
            self.session = response.headers().get(SESSION).cloned();
        }
        let kind = response.headers().get(CONTENT_TYPE);
        let kind = kind.and_then(|kind| kind.to_str().ok()).unwrap_or_default();
        let kind = kind
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let answer = match kind.as_str() {
            "application/json" => {
                let limit = self.limits.answer_bytes;
                let body = whole(response, limit).await.map_err(Broken::new)?;
                let body = body.ok_or_else(|| {
                    Broken::new(format!("its answer is longer than {limit} bytes"))
                })?;
                self.understood(&body, &asked)?
            }
            "text/event-stream" => self.stream(response, &asked).await?,
            _ => None,
        };
        let answer = answer.ok_or_else(|| Broken {
            // Neither of the protocols answers like this
            sign: Sign::Refused,
            ..Broken::new("what it sent is not an answer to the request")
        })?;
        let _ = found.send(*answer).await;
        Ok(())
    }

    /// The answer in a message, if it is one.
    fn understood(
        &mut self,
        json: &[u8],
        asked: &Asked,
    ) -> Result<Option<Box<ServerJsonRpcMessage>>, Broken> {
        let unreadable = |reason| Broken::new(format!("its answer cannot be read: {reason}"));
        match understand(json, Some(asked), self.limits.answer_values).map_err(unreadable)? {
            Line::Answer(answer) => {
                if asked.greeting && self.era == Era::Greeting {
                    self.version = version_in(json);
                }
                Ok(Some(answer))
            }
            Line::Question { .. } | Line::Other => Ok(None),
        }
    }

    /// Reads the events up to the answer. The others are passed over, but for
    /// the questions of an older server, which waits for a reply.
    async fn stream(
        &mut self,
        response: Response,
        asked: &Asked,
    ) -> Result<Option<Box<ServerJsonRpcMessage>>, Broken> {
        let limit = self.limits.answer_bytes;
        let body = response.bytes_stream().map_err(std::io::Error::other);
        // With room for the name of the field
        let mut lines = Lines::new(StreamReader::new(Box::pin(body)), limit + 16);
        let mut event = Vec::new();
        // Beside the reading: a server can wait for one before it goes on, or
        // go on without having looked at it
        let mut replies = JoinSet::new();
        let mut replied = 0;
        loop {
            let ended = lines.next().await.map_err(Broken::new)?.is_none();
            // The last line can lack its end, and JSON shows whether it is whole
            let line = lines.latest();
            let line = line.strip_suffix(b"\n").unwrap_or(line);
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if let Some(data) = line.strip_prefix(b"data:") {
                let data = data.strip_prefix(b" ").unwrap_or(data);
                if event.len() + data.len() > limit {
                    return Err(Broken::new(format!(
                        "its answer is longer than {limit} bytes"
                    )));
                }
                event.extend_from_slice(data);
                event.push(b'\n');
            }
            if !line.is_empty() && !ended {
                continue;
            }
            let data = std::mem::take(&mut event);
            if let Some(answer) = self.understood(&data, asked)? {
                return Ok(Some(answer));
            }
            if self.era == Era::Greeting && replied < REPLIES {
                if let Ok(Line::Question { id, method }) = understand(&data, None, 0) {
                    replied += 1;
                    if let Ok(json) = serde_json::to_vec(&reply_to(id, &method)) {
                        replies.spawn(self.request(json, HeaderMap::new()).send());
                    }
                }
            }
            if ended {
                return Err(Broken {
                    sign: Sign::Refused,
                    ..Broken::new("it ended the stream without an answer")
                });
            }
        }
    }

    /// The answer in a response that says no, or what that means.
    async fn answer_in(
        &mut self,
        response: Response,
        asked: &Asked,
    ) -> Result<Box<ServerJsonRpcMessage>, Broken> {
        let status = response.status();
        // Who has to sign in does not learn that from the protocol's error
        if [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN].contains(&status) {
            return Err(self.no(response, None).await);
        }
        let headers = response.headers().clone();
        let body = whole(response, SAID_BYTES).await.ok().flatten();
        let body = body.unwrap_or_default();
        // An older server can mean anything by such a number
        let code = code_in(&body).filter(|_| self.era == Era::Stateless);
        if code == Some(HEADER_MISMATCH) {
            let reason = "it says that the headers do not fit the call. Its tools may have changed";
            return Err(Broken::refused(reason));
        }
        match self.understood(&body, asked) {
            Ok(Some(answer)) => Ok(answer),
            // It is about this request, also if it could not read its number
            _ if code.is_some_and(is_later_error) => Err(Broken {
                sign: Sign::Stateless,
                ..Broken::refused(said(status, &body))
            }),
            _ => Err(self.refusal(status, &headers, &body)),
        }
    }

    async fn no(&self, response: Response, body: Option<Vec<u8>>) -> Broken {
        let (status, headers) = (response.status(), response.headers().clone());
        let body = match body {
            Some(body) => body,
            None => whole(response, SAID_BYTES)
                .await
                .ok()
                .flatten()
                .unwrap_or_default(),
        };
        self.refusal(status, &headers, &body)
    }

    fn refusal(&self, status: StatusCode, headers: &HeaderMap, body: &[u8]) -> Broken {
        let said = said(status, body);
        match status.as_u16() {
            401 | 403 => Broken::refused(match self.address.token {
                false => format!(
                    "it wants to know who you are ({said}). Lattice can send a token in a header, \
                     and cannot sign in through a browser yet"
                ),
                true => format!("it does not accept the token in the headers ({said})"),
            }),
            300..=399 => {
                let place = headers.get(LOCATION).and_then(|place| place.to_str().ok());
                let place = place.and_then(|place| self.address.url.join(place).ok());
                let place = place.map(|mut place| {
                    // Which can hold a key
                    place.set_query(None);
                    place.set_fragment(None);
                    place.to_string()
                });
                let place = place.unwrap_or_else(|| "another address".into());
                Broken {
                    // This one says that the request was taken, and where to
                    // look for what came of it
                    refused: status != StatusCode::SEE_OTHER,
                    ..Broken::new(format!(
                        "it sends Lattice on to {place}, where nothing is sent without your word"
                    ))
                }
            }
            404 if self.session.is_some() => {
                Broken::refused("it has ended this session. The next call begins a new one")
            }
            404 | 405 => Broken {
                sign: Sign::Refused,
                ..Broken::refused(format!(
                    "there is no MCP server that takes this ({said}). The address may be wrong, or \
                     have only the deprecated transport `sse`"
                ))
            },
            413 | 415 | 429 => Broken::refused(format!("it did not take the request: {said}")),
            400..=499 => Broken {
                sign: Sign::Refused,
                ..Broken::new(format!("it refused the request: {said}"))
            },
            // An older server can fail like this over a question it does not know
            _ => Broken {
                sign: Sign::Refused,
                ..Broken::new(format!("it has a problem of its own: {said}"))
            },
        }
    }
}

/// The error of a server that finds a header that does not fit the body.
const HEADER_MISMATCH: i32 = -32020;

fn code_in(body: &[u8]) -> Option<i32> {
    #[derive(Deserialize)]
    struct Says {
        error: Code,
    }
    #[derive(Deserialize)]
    struct Code {
        code: i32,
    }
    serde_json::from_slice::<Says>(body)
        .ok()
        .map(|says| says.error.code)
}

fn version_in(greeting: &[u8]) -> Option<HeaderValue> {
    #[derive(Deserialize)]
    struct Greeting {
        result: Agreed,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Agreed {
        protocol_version: String,
    }
    let greeting = serde_json::from_slice::<Greeting>(greeting).ok()?;
    HeaderValue::from_str(&greeting.result.protocol_version).ok()
}

/// A status, and what the server says about it. It is not cut or put in order
/// here: a key in it has to be found first, and that is for `CallFailure`.
fn said(status: StatusCode, body: &[u8]) -> String {
    match String::from_utf8_lossy(body).trim() {
        "" => format!("HTTP {status}"),
        said => format!("HTTP {status}: {said}"),
    }
}

/// All of a body, or none if it is longer than this.
async fn whole(mut response: Response, limit: usize) -> Result<Option<Vec<u8>>, String> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| told(&error))? {
        if body.len() + chunk.len() > limit {
            return Ok(None);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Some(body))
}

/// With what caused it, and without the address, which can hold a key.
fn told(error: &reqwest::Error) -> String {
    let mut causes = Vec::new();
    let mut cause = std::error::Error::source(error);
    while let Some(error) = cause {
        causes.push(error.to_string());
        cause = error.source();
    }
    let what = match (error.is_connect(), error.is_timeout()) {
        (true, _) => "it cannot be reached",
        (_, true) => "it takes too long",
        _ => "the connection broke",
    };
    match causes.last() {
        Some(cause) => format!("{what}: {cause}"),
        None => what.into(),
    }
}
