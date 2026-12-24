//! What the server writes, one message per line, reduced to the answer that is
//! waited for.
//!
//! A server decides on its own how much it writes, and some of it is not meant
//! for us: log lines, notifications, questions. So a line is looked at without
//! building anything from it, and only the answer to our own request is ever
//! kept. No more than one line is held, whatever the server does.
//!
//! A short line can still stand for a great many values, and each of them takes
//! far more memory than its text. So the values are counted before any is made.

use std::borrow::Cow;
use std::fmt;

use rmcp::model::{CustomResult, ErrorData, RequestId, ServerJsonRpcMessage, ServerResult};
use serde::de::{DeserializeOwned, DeserializeSeed, Deserializer, IgnoredAny, MapAccess};
use serde::de::{SeqAccess, Visitor};
use serde::Deserialize;
use serde_json::Value;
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

    /// The latest line again. After the last one it is what follows without an
    /// end of its own.
    pub fn latest(&self) -> &[u8] {
        &self.line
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

/// A request that has no answer yet.
#[derive(Clone, Debug)]
pub(super) struct Asked {
    pub id: RequestId,
    /// The SDK reads the answers of the greeting itself. All others are passed
    /// on as they are: it would first build every one a second time, to find
    /// out which of its types fits.
    pub greeting: bool,
}

/// An error is an answer that cannot be read. No other will come.
pub(super) fn understand(
    line: &[u8],
    asked: Option<&Asked>,
    most_values: usize,
) -> Result<Line, String> {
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
    let asked = asked.filter(|asked| asked.id.to_string() == id.to_string());
    let Some(asked) = asked.filter(|_| outline.result || outline.error) else {
        return Ok(Line::Other);
    };
    Count::check(line, most_values)?;
    let id = asked.id.clone();
    let answer = match asked.greeting {
        true => read::<ServerResult>(line, id)?,
        false => read::<Value>(line, id)?,
    };
    Ok(Line::Answer(Box::new(answer)))
}

fn read<T: DeserializeOwned + Into<AnyResult>>(
    line: &[u8],
    id: RequestId,
) -> Result<ServerJsonRpcMessage, String> {
    let answer = serde_json::from_slice::<Answer<T>>(line).map_err(|error| error.to_string());
    match answer? {
        Answer {
            result: Some(result),
            error: None,
        } => Ok(ServerJsonRpcMessage::response(result.into().0, id)),
        Answer {
            result: None,
            error: Some(error),
        } => Ok(ServerJsonRpcMessage::error(error, Some(id))),
        _ => Err("it has to be either a result or an error".into()),
    }
}

struct AnyResult(ServerResult);

impl From<ServerResult> for AnyResult {
    fn from(result: ServerResult) -> Self {
        Self(result)
    }
}

impl From<Value> for AnyResult {
    fn from(result: Value) -> Self {
        Self(ServerResult::CustomResult(CustomResult(result)))
    }
}

/// How many values there may still be, or none when there were too many. Every
/// string, number, list, object and so on is one, and the names in an object
/// are not.
struct Count<'a>(&'a mut Option<usize>);

impl Count<'_> {
    fn check(line: &[u8], most: usize) -> Result<(), String> {
        let mut left = Some(most);
        let mut line = serde_json::Deserializer::from_slice(line);
        let counted = Count(&mut left).deserialize(&mut line);
        counted.map_err(|error| match left {
            None => format!("it has more than {most} values"),
            Some(_) => error.to_string(),
        })
    }
}

impl<'de> DeserializeSeed<'de> for Count<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, value: D) -> Result<(), D::Error> {
        *self.0 = self.0.and_then(|left| left.checked_sub(1));
        if self.0.is_none() {
            return Err(serde::de::Error::custom("too many values"));
        }
        value.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Count<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any value")
    }

    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }
    fn visit_bool<E>(self, _: bool) -> Result<(), E> {
        Ok(())
    }
    fn visit_i64<E>(self, _: i64) -> Result<(), E> {
        Ok(())
    }
    fn visit_u64<E>(self, _: u64) -> Result<(), E> {
        Ok(())
    }
    fn visit_f64<E>(self, _: f64) -> Result<(), E> {
        Ok(())
    }
    fn visit_str<E>(self, _: &str) -> Result<(), E> {
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<(), A::Error> {
        while list.next_element_seed(Count(self.0))?.is_some() {}
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut object: A) -> Result<(), A::Error> {
        while object.next_key::<IgnoredAny>()?.is_some() {
            object.next_value_seed(Count(self.0))?;
        }
        Ok(())
    }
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
struct Answer<T> {
    result: Option<T>,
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
        let asked = Asked {
            id: RequestId::Number(7),
            greeting: false,
        };
        understand(line.as_bytes(), Some(&asked), 100)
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
            let nobody_asked = understand(answer.as_bytes(), None, 100);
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
    fn an_answer_may_have_as_many_values_as_the_limit_and_no_more() {
        // The message, its version and number, the result, and the list in it
        // are five. The list has as many again, of every kind.
        let line = |more: usize| {
            let rest = ",{\"a\":0}".repeat(more / 2);
            let rest = rest + &",\"[,{\"".repeat(more % 2);
            format!(r#"{{"jsonrpc":"2.0","id":7,"result":{{"x":[[],null,true,-1.5,{{}}{rest}]}}}}"#)
        };
        for more in [89, 90] {
            assert!(matches!(see(&line(more)), Ok(Line::Answer(_))), "{more}");
        }
        let error = see(&line(91)).unwrap_err();
        assert!(error.contains("more than 100 values"), "{error}");
        // A long text is one value
        let text = line(0).replace("true", &format!("\"{}\"", ",[".repeat(1000)));
        assert!(matches!(see(&text), Ok(Line::Answer(_))));
        // What nobody waits for is not built, so it is not counted either
        let other = line(91).replace(":7,", ":8,");
        assert!(matches!(see(&other), Ok(Line::Other)));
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
