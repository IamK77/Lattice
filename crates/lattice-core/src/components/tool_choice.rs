//! A request whose answer must not call a tool, because the loop has reached
//! its limit on rounds.
//!
//! The tools stay in the request. They are at the front of what a prompt cache
//! holds, and newer Claude models refuse their earlier thinking when the tools
//! are not the same any more:
//! <https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks>.
//! Every format has a `tool_choice` that can say `none`.
//!
//! Not every service heeds it, see [`HeedsNone`]. A gateway may refuse the
//! field, in the open or as a server error of its own, or drop it on the way
//! and let the model call a tool. For all of them the tools are left out, which
//! costs the cache and is what Lattice always did before.

use serde_json::{json, Value};

use super::model_common::stream_notice;
use super::model_compat::HeedsNone;
use crate::{Ctx, EventEnvelope};

const IGNORED: &str = "the service let the model call a tool although the request ruled that out. \
    That answer is dropped and is in no total; asking again without the tools";

/// What one adapter knows about its service.
#[derive(Default)]
pub(super) struct ToolChoice {
    /// The service let the model call a tool after `none`. That answer had to be
    /// paid for, so this is kept while the adapter runs.
    ignored: bool,
    /// What the service said when it refused the request at hand with `none`.
    /// The next one tries again, because the reason may have been another.
    refused: Option<String>,
}

/// How one request keeps the model from calling tools.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kept {
    /// It does not.
    Free,
    /// The tools are there, and the request has to say `none`.
    ByWord,
    /// The same, at a gateway that may fail because of it.
    ByWordInDoubt,
    /// The tools are not there.
    ByAbsence,
}

impl Kept {
    pub(super) fn by_word(self) -> bool {
        matches!(self, Self::ByWord | Self::ByWordInDoubt)
    }

    /// Whether a few server errors in a row are reason enough to go on without
    /// the tools. Elsewhere they are an outage, which is waited for.
    pub(super) fn in_doubt(self) -> bool {
        self == Self::ByWordInDoubt
    }
}

impl ToolChoice {
    /// Leaves the tools out if the service cannot be told not to call them.
    pub(super) fn apply(
        &self,
        request: &EventEnvelope,
        tools: &mut Value,
        heeds: HeedsNone,
    ) -> Kept {
        let none = tools.as_array().is_none_or(Vec::is_empty);
        // Services refuse the field in a request without tools.
        if request.payload["toolChoice"] != "none" || none {
            return Kept::Free;
        }
        match heeds {
            _ if self.ignored || self.refused.is_some() => {}
            HeedsNone::Yes => return Kept::ByWord,
            HeedsNone::Perhaps => return Kept::ByWordInDoubt,
            HeedsNone::No => {}
        }
        *tools = json!([]);
        Kept::ByAbsence
    }

    /// Whether to ask once more, without the tools. The answer so far then
    /// counts for nothing. If that fails as well, the error has both reasons.
    pub(super) fn ask_again(
        &mut self,
        kept: Kept,
        answer: &mut Value,
        request: &EventEnvelope,
        ctx: &Ctx,
    ) -> bool {
        let first = self.refused.take();
        if kept.by_word() {
            if calls_tools(answer) {
                // It is paid for, and no record will show it.
                ctx.notify(stream_notice(request, json!({"note": IGNORED})));
                self.ignored = true;
                return true;
            }
            self.refused = refusal(answer, kept.in_doubt()).map(str::to_owned);
            return self.refused.is_some();
        }
        let error = answer.pointer_mut("/error/message");
        if let (Some(first), Some(Value::String(second))) = (first, error) {
            let (one, two) = (readable(&first), readable(second));
            if one != two {
                *second = format!("{one}\nWithout the tools: {two}");
            }
        }
        false
    }
}

/// Services have their own words for not taking the field, or none. So any
/// refusal of the request counts. OpenRouter answers 404 when nobody behind it
/// takes the field: <https://github.com/zed-industries/zed/issues/36094>.
fn refusal(answer: &Value, in_doubt: bool) -> Option<&str> {
    let message = answer["error"]["message"].as_str()?;
    let (status, _) = status(message)?;
    let refused = matches!(status, 400 | 404 | 422) || (in_doubt && status >= 500);
    refused.then_some(message)
}

/// The HTTP status that the adapters put in front of an answer, and the answer.
fn status(message: &str) -> Option<(u16, &str)> {
    let mut starts = ["API error ", "HTTP "].into_iter();
    let rest = starts.find_map(|start| message.strip_prefix(start))?;
    let (status, body) = rest.split_once(": ")?;
    Some((status.parse().ok()?, body))
}

/// The sentence in a provider's answer, without the JSON around it. Claude's
/// has a new `request_id` each time, so two of them are never the same. What a
/// router says about the service behind it stays.
fn readable(message: &str) -> String {
    let sentence = || {
        let (status, body) = status(message)?;
        let body: Value = serde_json::from_str(body).ok()?;
        let error = body.get("error").filter(|e| e["metadata"].is_null())?;
        Some(format!(
            "API error {status}: {}",
            error["message"].as_str()?
        ))
    };
    sentence().unwrap_or_else(|| message.to_owned())
}

fn calls_tools(answer: &Value) -> bool {
    let calls = answer["toolCalls"].as_array();
    answer["status"] == "ok" && calls.is_some_and(|calls| !calls.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::core_events as ce;
    use crate::{EventDraft, EventLog};

    fn request(mut payload: Value) -> EventEnvelope {
        payload["model"] = json!("m");
        payload["input"] = json!({"parts": [], "fingerprint": ""});
        let draft = EventDraft::new(ce::MODEL_CALL_STARTED, &[], payload);
        let mut log = EventLog::in_memory(ce::core_event_decls(), "test");
        log.append(draft, "loop").unwrap()
    }

    /// OpenAI refuses `tool_choice` in a request without tools.
    #[test]
    fn there_is_nothing_to_say_without_tools_or_without_a_limit() {
        let limited = request(json!({"toolChoice": "none"}));
        let free = request(json!({}));
        let look = json!([{"name": "look"}]);
        for (request, given, left, kept) in [
            (&limited, look.clone(), &look, Kept::ByWord),
            (&limited, json!([]), &json!([]), Kept::Free),
            (&limited, Value::Null, &Value::Null, Kept::Free),
            (&free, look.clone(), &look, Kept::Free),
        ] {
            let mut tools = given;
            let found = ToolChoice::default().apply(request, &mut tools, HeedsNone::Yes);
            assert!(found == kept && tools == *left, "{tools}");
        }
    }

    /// At a service that documents the word, server errors are an outage, which
    /// has been waited for by then.
    #[test]
    fn what_counts_as_a_refusal() {
        let answer = |message: &str| json!({"error": {"message": message}});
        for (message, sure, in_doubt) in [
            ("API error 400: no", true, true),
            ("HTTP 422: no", true, true),
            ("API error 404: no", true, true),
            ("API error 500: ", false, true),
            ("HTTP 503: busy", false, true),
            ("API error 401: no", false, false),
            ("HTTP 429: busy", false, false),
            ("could not reach it: refused", false, false),
        ] {
            let answer = answer(message);
            let found = [false, true].map(|doubt| refusal(&answer, doubt).is_some());
            assert_eq!(found, [sure, in_doubt], "{message}");
        }
    }

    #[test]
    fn only_what_differs_is_said_twice() {
        let body = |words: &str, id: u8| {
            let body = json!({"error": {"message": words}, "request_id": id});
            format!("API error 400: {body}")
        };
        let (long, none) = ("prompt is too long", "tool_choice: none is not supported");
        assert_eq!(readable(&body(long, 1)), readable(&body(long, 2)));
        assert_eq!(readable(&body(none, 1)), format!("API error 400: {none}"));
        let routed = "HTTP 400: {\"error\":{\"message\":\"m\",\"metadata\":{\"raw\":\"why\"}}}";
        for whole in [routed, "HTTP 502: <html>", "cannot reach it"] {
            assert_eq!(readable(whole), whole);
        }
    }
}
