//! What requests do differently because the endpoint refused them as they were.
//!
//! The endpoints that speak this format contradict each other about thinking.
//! DeepSeek needs a thinking block in front of every tool call, signed or not;
//! Claude takes none without a signature. A summary is asked for with thinking
//! off; most Claude models always think and refuse that:
//! <https://platform.claude.com/docs/en/build-with-claude/thinking/turn-off/troubleshooting>.
//! And a service may take a cache marker on the system prompt but none in the
//! conversation.
//!
//! So a request goes out as it is until an endpoint refuses it, in the
//! documented words where there are any. Nothing is guessed here from a model
//! name or an address: a gateway can rename a model. The ledger is not touched
//! in any case.

use std::borrow::Cow;

use serde_json::{json, Value};

use super::cache::{is_marked, unmark_conversation};
use super::earlier_thinking::{self, keeping, EarlierThinking};

/// Parts of the two answers to `disabled`: the model always thinks, or it has
/// another word for it. Low effort is documented to work on both.
const ALWAYS_THINKS: [&str; 2] = ["thinking.type.disabled", "between_tools"];

/// The end of the answer to a thinking block without a signature.
const UNSIGNED: &str = ".signature: Field required";

/// The least output limit for a reply that was not meant to think and now
/// does, because thinking counts toward the limit. A summary gets 1024 tokens.
const ROOM_TO_THINK: u64 = 8192;

const THINKS_ANYWAY: &str =
    "this model cannot turn thinking off; it now thinks at `low`, its lowest effort";

/// What the endpoint has refused so far. Kept while the adapter runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Refused {
    thinking_off: bool,
    unsigned_thinking: bool,
    cache_markers: bool,
    earlier: EarlierThinking,
}

impl Refused {
    /// The body to send, and the beta header it needs.
    pub(super) fn request(self, body: &Value) -> (Cow<'_, Value>, Option<&'static str>) {
        let mut body = Cow::Borrowed(body);
        if self.thinking_off && turns_thinking_off(&body) {
            think_least(body.to_mut());
        }
        if self.cache_markers {
            unmark_conversation(body.to_mut());
        }
        // One that ties thinking to the conversation checks signatures as well.
        let signed_only = self.unsigned_thinking || self.earlier != EarlierThinking::AsRecorded;
        if signed_only && has_unsigned_thinking(&body) {
            body = Cow::Owned(keeping(&body, |block| !is_unsigned(block)));
        }
        match body {
            Cow::Borrowed(body) => self.earlier.request(body),
            Cow::Owned(body) => {
                let (body, beta) = self.earlier.request(&body);
                (Cow::Owned(body.into_owned()), beta)
            }
        }
    }

    /// What to try next after `failure` answered the request `sent`, or `None`
    /// if the failure is something else or nothing is left to try.
    pub(super) fn after(mut self, failure: &Value, sent: &Value) -> Option<Self> {
        let message = failure["error"]["message"].as_str()?;
        let bad_request = message.starts_with("API error 400: ");
        let about = |words: &str| bad_request && message.contains(words);
        if turns_thinking_off(sent) && ALWAYS_THINKS.into_iter().any(about) {
            self.thinking_off = true;
        } else if has_unsigned_thinking(sent) && about(UNSIGNED) {
            self.unsigned_thinking = true;
        } else if refuses_markers(message) && earlier_thinking::sends(sent, is_marked) {
            self.cache_markers = true;
        } else {
            self.earlier = self.earlier.after(failure, sent)?;
        }
        Some(self)
    }

    /// What to start the next request with, now that `sent` was accepted.
    pub(super) fn settled(mut self, sent: &Value) -> Self {
        self.earlier = self.earlier.settled(sent);
        self
    }

    /// What to tell the person about requests that change from `before` to this.
    /// One text of one or two lines, because a frontend may show only the last
    /// of several notices.
    pub(super) fn note(self, before: Self) -> Option<String> {
        let thinks = (self.thinking_off && !before.thinking_off).then_some(THINKS_ANYWAY);
        let recorded = EarlierThinking::AsRecorded;
        let forgets = (self.earlier != recorded && before.earlier == recorded)
            .then_some(earlier_thinking::NOTE);
        let notes: Vec<_> = thinks.into_iter().chain(forgets).collect();
        (!notes.is_empty()).then(|| notes.join("\n"))
    }
}

/// No service documents what it says here. Whatever it is about the markers,
/// the request can do without the ones in the conversation.
fn refuses_markers(message: &str) -> bool {
    let bad_request = ["API error 400: ", "API error 422: "];
    bad_request.iter().any(|start| message.starts_with(start)) && message.contains("cache_control")
}

fn turns_thinking_off(body: &Value) -> bool {
    body["thinking"]["type"] == "disabled"
}

/// What the refusal asks for: no `thinking` field, and the lowest effort.
fn think_least(body: &mut Value) {
    if let Some(fields) = body.as_object_mut() {
        fields.remove("thinking");
    }
    body["output_config"]["effort"] = json!("low");
    let most = body["max_tokens"].as_u64().unwrap_or(0);
    body["max_tokens"] = json!(most.max(ROOM_TO_THINK));
}

fn is_unsigned(block: &Value) -> bool {
    block["type"] == "thinking" && !block["signature"].is_string()
}

fn has_unsigned_thinking(body: &Value) -> bool {
    earlier_thinking::sends(body, is_unsigned)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OFF: &str = "\"thinking.type.disabled\" is not supported for this model.";
    const NO_SIGNATURE: &str = "messages.1.content.0.thinking.signature: Field required";
    const NO_MARKER: &str =
        "messages.0.content.0.text.cache_control: Extra inputs are not permitted";

    fn body() -> Value {
        json!({
            "max_tokens": 1024,
            "thinking": {"type": "disabled"},
            "messages": [
                {"role": "user", "content": "plain text"},
                {"role": "assistant", "content": [{"type": "thinking", "thinking": "unsigned"}]},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "", "signature": "s"},
                    {"type": "redacted_thinking", "data": "d"},
                    {"type": "thinking", "thinking": ""},
                    {"type": "tool_use", "id": "a", "name": "look", "input": {}}]},
            ],
        })
    }

    fn failure(status: u16, message: &str) -> Value {
        json!({"error": {"message": format!("API error {status}: {message}")}})
    }

    #[test]
    fn each_refusal_changes_what_it_is_about() {
        let body = body();
        let start = Refused::default();
        assert_eq!(start.request(&body), (Cow::Borrowed(&body), None));

        let thinks = start.after(&failure(400, OFF), &body).unwrap();
        let sent = thinks.request(&body).0;
        assert!(sent.get("thinking").is_none());
        assert_eq!(sent["output_config"], json!({"effort": "low"}));
        assert_eq!(sent["max_tokens"], ROOM_TO_THINK);
        assert_eq!(sent["messages"], body["messages"]);

        let signed = start.after(&failure(400, NO_SIGNATURE), &body).unwrap();
        let sent = signed.request(&body).0;
        assert_eq!(sent["thinking"], body["thinking"]);
        assert_eq!(sent["max_tokens"], 1024);
        assert_eq!(
            sent["messages"],
            json!([body["messages"][0], {"role": "assistant", "content": [
                {"type": "thinking", "thinking": "", "signature": "s"},
                {"type": "redacted_thinking", "data": "d"},
                {"type": "tool_use", "id": "a", "name": "look", "input": {}}]}])
        );

        assert_eq!(signed.note(start), None);
        assert_eq!(thinks.note(start).unwrap(), THINKS_ANYWAY);
        assert_eq!(thinks.note(thinks), None);
        let forgets = Refused {
            earlier: EarlierThinking::LeaveOut,
            ..thinks
        };
        let both = forgets.note(start).unwrap();
        assert!(both.starts_with(THINKS_ANYWAY) && both.ends_with(earlier_thinking::NOTE));
    }

    #[test]
    fn refused_markers_go_from_the_conversation_only() {
        let marker = json!({"type": "ephemeral"});
        let mut sent = body();
        sent["system"] = json!([{"type": "text", "text": "s", "cache_control": marker}]);
        let expected = {
            let mut body = sent.clone();
            body["messages"][0] =
                json!({"role": "user", "content": [{"type": "text", "text": "t"}]});
            body
        };
        sent["messages"][0] = json!({"role": "user", "content": [
            {"type": "text", "text": "t", "cache_control": marker}]});
        for status in [400, 422] {
            let failure = failure(status, NO_MARKER);
            let next = Refused::default().after(&failure, &sent).unwrap();
            assert_eq!(*next.request(&sent).0, expected);
            assert_eq!(
                next.note(Refused::default()),
                None,
                "it costs no more than before"
            );
            assert_eq!(next.after(&failure, &expected), None);
        }
    }

    /// A larger limit stays, and so does a level that somebody chose.
    #[test]
    fn a_request_that_thinks_is_left_alone() {
        let mut body = body();
        let thinks = Refused::default().after(&failure(400, OFF), &body).unwrap();
        body["max_tokens"] = json!(64_000);
        assert_eq!(thinks.request(&body).0["max_tokens"], 64_000);
        body.as_object_mut().unwrap().remove("thinking");
        body["output_config"] = json!({"effort": "max"});
        assert_eq!(thinks.request(&body).0, Cow::Borrowed(&body));
    }

    #[test]
    fn nothing_else_leads_to_another_request() {
        let start = Refused::default();
        let mut plain = body();
        plain.as_object_mut().unwrap().remove("thinking");
        plain["messages"] = json!([{"role": "user", "content": "hi"}]);
        for (failure, sent) in [
            (json!({"status": "cancelled"}), &body()),
            (failure(400, "prompt is too long"), &body()),
            (failure(529, OFF), &body()),
            (failure(529, NO_SIGNATURE), &body()),
            // The request does not hold what the refusal is about.
            (failure(400, OFF), &plain),
            (failure(400, NO_SIGNATURE), &plain),
            (failure(400, NO_MARKER), &plain),
        ] {
            assert_eq!(start.after(&failure, sent), None, "{failure}");
        }
        // Whatever the endpoint repeats, each step is taken once.
        for words in [OFF, NO_SIGNATURE] {
            let failure = failure(400, words);
            let next = start.after(&failure, &body()).unwrap();
            assert_eq!(next.after(&failure, &next.request(&body()).0), None);
        }
    }
}
