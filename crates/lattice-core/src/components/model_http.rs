//! Shared pre-response retry discipline for the model transports.
//! A successful HTTP response leaves this helper before its body is read;
//! stream failures are never replayed here. Intermediate failures stay inside
//! one model call, where a notice tells the person about each of them, and
//! cancellation wins over another attempt or a ready timer.
use std::cell::Cell;
use std::fmt;
use std::future::Future;
use std::time::Duration;

use reqwest::{Client, ClientBuilder, Request, RequestBuilder, Response, StatusCode};
use serde_json::{json, Value};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::model_common::{error_info, full_cause};

const MAX_RETRIES: usize = 10;
const INITIAL_DELAY: Duration = Duration::from_millis(200);
const MAX_DELAY: Duration = Duration::from_secs(30);

/// For one connection, with looking up the name and TLS.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long to go on when no connection comes about, the last try included.
/// Nothing at the other end is busy then, and a person is waiting.
const UNREACHABLE: Duration = Duration::from_secs(60);
/// The longest pause while that is so. With longer ones, there would be no try
/// in the second half of that time.
const UNREACHABLE_DELAY: Duration = Duration::from_secs(10);

/// After so many server errors in a row, one try has the other form of a request.
const ERRORS_BEFORE_OTHER_FORM: usize = 2;

/// A connect timeout, and nothing else: a model may take minutes to answer, so an
/// overall timeout would cut off real work.
pub(super) fn client() -> Client {
    builder().build().expect("HTTP client builds")
}

fn builder() -> ClientBuilder {
    Client::builder().connect_timeout(CONNECT_TIMEOUT)
}

#[derive(Debug)]
pub(super) enum SendError {
    Cancelled,
    Transport(reqwest::Error),
    NotReplayable,
}

impl SendError {
    pub(super) fn retryable(&self) -> bool {
        match self {
            Self::Transport(error) => !error.is_builder() && !error.is_redirect(),
            Self::Cancelled | Self::NotReplayable => false,
        }
    }
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("model request cancelled"),
            Self::Transport(error) => fmt::Display::fmt(error, f),
            Self::NotReplayable => f.write_str("model request body cannot be replayed"),
        }
    }
}

impl std::error::Error for SendError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Transport(error) => Some(error),
            _ => None,
        }
    }
}

fn retryable_status(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()
}

/// What went wrong with a try that can be repeated.
struct Failure {
    /// In words for the person, with the name of the service.
    what: String,
    /// There was no connection.
    unreachable: bool,
    /// The caller goes on, with another request.
    handed_over: bool,
}

impl Failure {
    /// With `only_success`, no answer but a success is final.
    fn of(
        outcome: &Result<Response, SendError>,
        service: &str,
        only_success: bool,
    ) -> Option<Self> {
        let (what, unreachable) = match outcome {
            Ok(response)
                if retryable_status(response.status())
                    || (only_success && !response.status().is_success()) =>
            {
                let status = response.status();
                let reason = status.canonical_reason().unwrap_or("");
                let what = format!("{service} answered {} {reason}", status.as_u16());
                (what.trim_end().to_string(), false)
            }
            Err(error @ SendError::Transport(cause)) if error.retryable() => {
                let unreachable = cause.is_connect();
                let what = match unreachable {
                    true if cause.is_timeout() => {
                        format!("cannot reach {service}: the connection timed out")
                    }
                    true => format!("cannot reach {service}: {}", innermost(cause)),
                    false => format!("{service} did not answer: {}", innermost(cause)),
                };
                (what, unreachable)
            }
            _ => return None,
        };
        Some(Self {
            what,
            unreachable,
            handed_over: false,
        })
    }
}

/// Without the way there, which names the whole address, and without the number
/// that the system has for it. The error in the end has both.
fn innermost(error: &reqwest::Error) -> String {
    let mut at: &dyn std::error::Error = error;
    while let Some(inner) = at.source() {
        at = inner;
    }
    let said = at.to_string();
    let words = said.split(" (os error").next().unwrap_or_default();
    words.to_string()
}

fn service(request: &Request) -> String {
    let host = request.url().host_str().unwrap_or("the model service");
    match request.url().port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    }
}

/// Request bytes and headers are cloned, not rebuilt from changing input.
/// No response body is inspected until the retry loop has returned. `tell` is
/// for the person who is waiting, and gets one line after each failed try.
pub(super) async fn send(
    client: &Client,
    request: Request,
    token: &CancellationToken,
    tell: &dyn Fn(String),
) -> Result<Response, SendError> {
    let sent = send_either(client, request, None, false, token, tell).await;
    sent.map(|(response, _)| response)
}

/// Like [`send`], for a service that may not take this form of the request. Some
/// gateways report that as an error of their own, like an outage. So one of the
/// tries, but not the last, has the `other` form, and counts only if it succeeds.
/// There are not more tries for it.
///
/// With `in_doubt`, the service may fail because the request rules out tools.
/// Then the same number of errors in a row, or one more after the other form,
/// is a final answer, and the caller asks again without the tools.
///
/// Also returns whether the response is to the other form. It is a success then.
pub(super) async fn send_either(
    client: &Client,
    request: Request,
    other: Option<Request>,
    in_doubt: bool,
    token: &CancellationToken,
    tell: &dyn Fn(String),
) -> Result<(Response, bool), SendError> {
    let service = service(&request);
    let (tries, errors) = (Cell::new(0), Cell::new(0));
    let other = Cell::new(other);
    let sent_other = Cell::new(false);
    let response = retry(
        token,
        || {
            let last = tries.replace(tries.get() + 1) == MAX_RETRIES;
            let turn = match errors.get() {
                ERRORS_BEFORE_OTHER_FORM if !last => other.take(),
                _ => None,
            };
            sent_other.set(turn.is_some());
            let copy = turn.or_else(|| request.try_clone());
            async {
                let copy = copy.ok_or(SendError::NotReplayable)?;
                client.execute(copy).await.map_err(SendError::Transport)
            }
        },
        |outcome| {
            let error = matches!(outcome, Ok(response) if response.status().is_server_error());
            errors.set(if error { errors.get() + 1 } else { 0 });
            let mut failure = Failure::of(outcome, &service, sent_other.get())?;
            let left = other.take();
            let enough = ERRORS_BEFORE_OTHER_FORM + usize::from(left.is_some());
            failure.handed_over = in_doubt && errors.get() >= enough;
            other.set(left);
            Some(failure)
        },
        |line| match line {
            Some(line) => tell(line),
            None => tell(format!("{service} answers now")),
        },
    )
    .await
    .unwrap_or(Err(SendError::Cancelled))?;
    Ok((response, sent_other.get()))
}

/// `tell` gets a line for each failure, and `None` when a try succeeds after one.
async fn retry<T, E, F, Fut>(
    token: &CancellationToken,
    mut attempt: F,
    failure: impl Fn(&Result<T, E>) -> Option<Failure>,
    tell: impl Fn(Option<String>),
) -> Option<Result<T, E>>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    let mut delay = INITIAL_DELAY;
    // Since when no connection has come about
    let mut unreachable = None;
    for retried in 0..=MAX_RETRIES {
        if token.is_cancelled() {
            return None;
        }
        let began = Instant::now();
        let outcome = tokio::select! {
            biased;
            _ = token.cancelled() => return None,
            outcome = attempt() => outcome,
        };
        let Some(failure) = failure(&outcome) else {
            if retried > 0 && outcome.is_ok() {
                tell(None);
            }
            return Some(outcome);
        };
        if failure.handed_over {
            let what = failure.what;
            tell(Some(format!("{what}. Trying again without the tools")));
            return Some(outcome);
        }
        let mut pause = delay;
        let mut last = retried == MAX_RETRIES;
        let mut bound = format!(" of {MAX_RETRIES}");
        if failure.unreachable {
            pause = pause.min(UNREACHABLE_DELAY);
            let since: Instant = *unreachable.get_or_insert(began);
            last |= since.elapsed() + pause + CONNECT_TIMEOUT > UNREACHABLE;
            bound = ", for a minute at most".to_string();
        } else {
            unreachable = None;
        }
        let what = failure.what;
        if last {
            tell(Some(format!("{what}. Gave up after {} tries", retried + 1)));
            return Some(outcome);
        }
        let next = retried + 1;
        tell(Some(format!(
            "{what}. Trying again in {pause:?} (retry {next}{bound})"
        )));
        // Release the failed response/connection before waiting.
        drop(outcome);
        tokio::select! {
            biased;
            _ = token.cancelled() => return None,
            _ = tokio::time::sleep(pause) => {},
        }
        delay = delay.saturating_mul(2).min(MAX_DELAY);
    }
    unreachable!("retry budget always produces a final outcome")
}

/// Preserve the existing Anthropic/Chat Completions error vocabulary.
/// Responses shares `send_either`, but keeps its own response/error
/// normalization. For `in_doubt`, see there.
pub(super) async fn send_chat(
    client: &Client,
    request: RequestBuilder,
    in_doubt: bool,
    url: &str,
    token: &CancellationToken,
    tell: &dyn Fn(String),
) -> Result<Response, Value> {
    let outcome = match request.build() {
        Ok(request) => send_either(client, request, None, in_doubt, token, tell).await,
        Err(error) => Err(SendError::Transport(error)),
    };
    match outcome {
        Ok((response, _)) if response.status().is_success() => Ok(response),
        Ok((response, _)) => {
            let status = response.status().as_u16();
            let detail = tokio::select! {
                biased;
                _ = token.cancelled() => return Err(json!({"status":"cancelled"})),
                detail = response.text() => detail.unwrap_or_default(),
            };
            Err(chat_http_failure(status, &detail))
        }
        Err(SendError::Cancelled) => Err(json!({"status":"cancelled"})),
        Err(error) => {
            let message = format!("could not reach {url}: {}", full_cause(&error));
            Err(json!({"status":"error", "error":error_info(
                "environment.network", &message, "environment", error.retryable(), error.retryable()
            )}))
        }
    }
}

fn chat_http_failure(status: u16, detail: &str) -> Value {
    let (code, blame, retryable) = match status {
        429 => ("provider.rate_limit", "provider", true),
        500..=599 => ("provider.unavailable", "provider", true),
        _ => ("provider.bad_request", "request", false),
    };
    let message = format!("API error {status}: {detail}");
    json!({"status":"error", "error":error_info(code, &message, blame, retryable, retryable)})
}

#[cfg(test)]
#[path = "model_http/tests.rs"]
mod tests;
