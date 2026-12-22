//! What requests do differently because the endpoint refused them as they were.
//!
//! The endpoints that speak this format contradict each other about thinking.
//! DeepSeek needs a thinking block in front of every tool call, signed or not;
//! Claude takes none without a signature:
//! <https://platform.claude.com/docs/en/build-with-claude/thinking-troubleshooting>.
//!
//! So a request goes out as it always did until an endpoint refuses it in the
//! documented words. Nothing is guessed from a model name or an address: a
//! gateway can rename a model. The ledger is not touched in any case.

use std::borrow::Cow;

use serde_json::Value;

use super::earlier_thinking::{self, keeping, EarlierThinking};

/// The end of the answer to a thinking block without a signature.
const UNSIGNED: &str = ".signature: Field required";

/// What the endpoint has refused so far. Kept while the adapter runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Refused {
    unsigned_thinking: bool,
    earlier: EarlierThinking,
}

impl Refused {
    /// The body to send, and the beta header it needs.
    pub(super) fn request(self, body: &Value) -> (Cow<'_, Value>, Option<&'static str>) {
        let mut body = Cow::Borrowed(body);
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
        if has_unsigned_thinking(sent) && bad_request && message.contains(UNSIGNED) {
            self.unsigned_thinking = true;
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
    pub(super) fn notes(self, before: Self) -> impl Iterator<Item = &'static str> {
        let recorded = EarlierThinking::AsRecorded;
        let forgets = (self.earlier != recorded && before.earlier == recorded)
            .then_some(earlier_thinking::NOTE);
        forgets.into_iter()
    }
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
    use serde_json::json;

    const NO_SIGNATURE: &str = "messages.1.content.0.thinking.signature: Field required";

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

        assert_eq!(start.notes(start).count(), 0);
        assert_eq!(signed.notes(start).count(), 0);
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
            (failure(529, NO_SIGNATURE), &body()),
            // The request does not hold what the refusal is about.
            (failure(400, NO_SIGNATURE), &plain),
        ] {
            assert_eq!(start.after(&failure, sent), None, "{failure}");
        }
        // Whatever the endpoint repeats, each step is taken once.
        let failure = failure(400, NO_SIGNATURE);
        let next = start.after(&failure, &body()).unwrap();
        assert_eq!(next.after(&failure, &next.request(&body()).0), None);
    }
}
