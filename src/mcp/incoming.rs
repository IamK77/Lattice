//! What the server writes, one message per line, reduced to the answer that is
//! waited for.
//!
//! A server decides on its own how much it writes, and some of it is not meant
//! for us: log lines, notifications, questions. So a line is looked at without
//! building anything from it, and only the answer to our own request is ever
//! kept. No more than one line is held, whatever the server does.

use std::borrow::Cow;
use std::fmt;

use rmcp::model::{ErrorData, RequestId, ServerJsonRpcMessage, ServerResult};
use serde::de::{Deserializer, IgnoredAny, Visitor};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

/// Read at once, and kept for the next line after a long one
const CHUNK: usize = 64 * 1024;

pub(super) struct Lines<R> {
    output: BufReader<R>,
    line: Vec<u8>,
    limit: usize,
}

impl<R: AsyncRead + Unpin> Lines<R> {
    pub fn new(output: R, limit: usize) -> Self {
        Self {
            output: BufReader::with_capacity(CHUNK, output),
            line: Vec::new(),
            limit,
        }
    }

    /// The next line, or none at the end of the output. A line over the limit
    /// is an error as soon as it is, not when it ends: nothing can tell whether
    /// it was the answer.
    pub async fn next(&mut self) -> Result<Option<&[u8]>, String> {
        self.line.clear();
        self.line.shrink_to(CHUNK);
        loop {
            if self.output.buffer().is_empty() {
                // The runtime's one thread keeps the clock as well. A server
                // that never pauses would keep it from looking at it.
                tokio::task::yield_now().await;
            }
            let read = self.output.fill_buf().await;
            let read = read.map_err(|error| format!("its output cannot be read: {error}"))?;
            if read.is_empty() {
                return Ok(None);
            }
            let end = read.iter().position(|byte| *byte == b'\n');
            let taken = end.map_or(read.len(), |end| end + 1);
            if self.line.len() + taken > self.limit {
                return Err(format!("it wrote a line longer than {} bytes", self.limit));
            }
            self.line.extend_from_slice(&read[..taken]);
            self.output.consume(taken);
            if end.is_some() {
                return Ok(Some(&self.line));
            }
        }
    }
}

#[derive(Debug)]
pub(super) enum Line {
    /// For the request that is waited for
    Answer(Box<ServerJsonRpcMessage>),
    /// Something the server wants to know from us
    Question { id: RequestId, method: String },
    /// Nobody waits for it, or it is no message at all
    Other,
}

/// An error is an answer that cannot be read. No other will come.
pub(super) fn understand(line: &[u8], asked: Option<&RequestId>) -> Result<Line, String> {
    let Ok(outline) = serde_json::from_slice::<Outline>(line) else {
        return Ok(Line::Other);
    };
    let Some(Id(id)) = outline.id.filter(|_| outline.jsonrpc == "2.0") else {
        return Ok(Line::Other);
    };
    if let Some(method) = outline.method {
        let method = method.into_owned();
        return Ok(Line::Question { id, method });
    }
    // Some servers write the number they were given as a string
    let asked = asked.filter(|asked| asked.to_string() == id.to_string());
    let Some(asked) = asked.filter(|_| outline.result || outline.error) else {
        return Ok(Line::Other);
    };
    let answer = serde_json::from_slice::<Answer>(line).map_err(|error| error.to_string());
    let asked = asked.clone();
    let answer = match answer? {
        Answer {
            result: Some(result),
            error: None,
        } => ServerJsonRpcMessage::response(result, asked),
        Answer {
            result: None,
            error: Some(error),
        } => ServerJsonRpcMessage::error(error, Some(asked)),
        _ => return Err("it has to be either a result or an error".into()),
    };
    Ok(Line::Answer(Box::new(answer)))
}

/// Enough to see what a line is. The rest is checked to be JSON and not kept.
#[derive(Deserialize)]
struct Outline<'a> {
    #[serde(borrow)]
    jsonrpc: Cow<'a, str>,
    id: Option<Id>,
    #[serde(borrow)]
    method: Option<Cow<'a, str>>,
    #[serde(default, deserialize_with = "present")]
    result: bool,
    #[serde(default, deserialize_with = "present")]
    error: bool,
}

#[derive(Deserialize)]
struct Answer {
    result: Option<ServerResult>,
    error: Option<ErrorData>,
}

fn present<'de, D: Deserializer<'de>>(field: D) -> Result<bool, D::Error> {
    IgnoredAny::deserialize(field).map(|_| true)
}

/// A number or a string. The SDK's own type first builds whatever is there.
struct Id(RequestId);

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(id: D) -> Result<Self, D::Error> {
        struct Scalar;
        impl Visitor<'_> for Scalar {
            type Value = Id;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a number or a string")
            }

            fn visit_i64<E>(self, id: i64) -> Result<Id, E> {
                Ok(Id(RequestId::Number(id)))
            }

            fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<Id, E> {
                i64::try_from(id)
                    .map_err(E::custom)
                    .map(RequestId::Number)
                    .map(Id)
            }

            fn visit_str<E>(self, id: &str) -> Result<Id, E> {
                Ok(Id(RequestId::String(id.into())))
            }
        }
        id.deserialize_any(Scalar)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn see(line: &str) -> Result<Line, String> {
        understand(line.as_bytes(), Some(&RequestId::Number(7)))
    }

    #[test]
    fn only_the_answer_that_is_waited_for_is_kept() {
        for answer in [
            r#"{"jsonrpc":"2.0","id":7,"result":{"content":[]}}"#,
            r#"{"id":"7","result":{},"jsonrpc":"2.0"}"#,
            r#"{"jsonrpc":"2.0","id":7,"error":{"code":-32602,"message":"no"}}"#,
            "{\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{\"content\":[]}}\r\n",
        ] {
            assert!(matches!(see(answer), Ok(Line::Answer(_))), "{answer}");
            let nobody_asked = understand(answer.as_bytes(), None);
            assert!(matches!(nobody_asked, Ok(Line::Other)), "{answer}");
        }
        for other in [
            "",
            "Listening on stdio",
            r#"{"jsonrpc":"2.0","id":7,"result":"#,
            r#"{"level":30,"id":7,"error":"cannot connect"}"#,
            r#"{"jsonrpc":"1.0","id":7,"result":{"content":[]}}"#,
            r#"{"jsonrpc":"2.0","id":8,"result":{"content":[]}}"#,
            r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"parse"}}"#,
            r#"{"jsonrpc":"2.0","id":[7],"result":{"content":[]}}"#,
            r#"{"jsonrpc":"2.0","id":7}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/progress","params":{}}"#,
            r#"[{"jsonrpc":"2.0","id":7,"result":{"content":[]}}]"#,
        ] {
            assert!(matches!(see(other), Ok(Line::Other)), "{other}");
        }
        let question = see(r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#);
        assert!(matches!(question, Ok(Line::Question { method, .. }) if method == "ping"));
    }

    #[test]
    fn an_answer_that_cannot_be_read_is_not_passed_over() {
        for broken in [
            r#"{"jsonrpc":"2.0","id":7,"error":"boom"}"#,
            r#"{"jsonrpc":"2.0","id":7,"result":null}"#,
            r#"{"jsonrpc":"2.0","id":7,"result":{},"error":{"code":1,"message":"x"}}"#,
        ] {
            assert!(see(broken).is_err(), "{broken}");
        }
    }

    #[test]
    fn a_line_may_be_as_long_as_the_limit_and_no_longer() {
        let runtime = tokio::runtime::Builder::new_current_thread().build();
        runtime.unwrap().block_on(async {
            // Longer than what is read at once, so that it counts while reading
            let limit = 3 * CHUNK;
            for length in [limit - 1, limit] {
                let text = format!("{}\nnext\n", "x".repeat(length - 1));
                let mut lines = Lines::new(text.as_bytes(), limit);
                assert_eq!(lines.next().await.unwrap().unwrap().len(), length);
                assert_eq!(lines.next().await.unwrap().unwrap(), b"next\n");
                assert_eq!(lines.next().await.unwrap(), None);
            }
            // Without its end: it is too long already
            let text = "x".repeat(limit + 1);
            let mut lines = Lines::new(text.as_bytes(), limit);
            let error = lines.next().await.unwrap_err();
            assert!(error.contains(&limit.to_string()), "{error}");
        });
    }
}
