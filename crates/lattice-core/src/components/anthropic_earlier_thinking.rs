//! What a request does with the thinking of earlier turns.
//!
//! Some Claude models tie each thinking block to the system prompt, the tools
//! and the messages before it, and refuse a request that sends the block back
//! after any of those changed:
//! <https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks>.
//! In a long conversation they do change. A summary replaces old turns, old
//! tool results are shortened, the prompt or the tools are updated, and the
//! call that writes a summary has instructions of its own.
//!
//! Thinking goes back as recorded until an endpoint refuses it for exactly
//! this reason. Nothing is guessed from a model name or an address: a gateway
//! can rename a model, and other services speak this format without the check,
//! some of them insisting on the thinking. Those never see a difference.
//! The ledger keeps every block in any case.

use std::borrow::Cow;

use serde_json::{json, Value};

/// Lets a request carry the setting that [`EarlierThinking::DropChanged`] uses.
const BETA: &str = "thinking-binding-controls-2026-08-01";

/// The only part of the message that the documentation says to match on.
const REFUSAL: &str = "The block is bound to a different conversation";

/// Said once, when requests stop carrying thinking as it was recorded.
pub(super) const NOTE: &str = "this model refuses earlier thinking once the conversation \
     before it has changed; requests now leave that thinking out (the record keeps it)";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum EarlierThinking {
    #[default]
    AsRecorded,
    /// Ask the endpoint to drop the blocks that no longer match, and only
    /// those. `proven` once it has accepted a request that asks for it.
    DropChanged { proven: bool },
    /// Send none, because the endpoint does not take that setting.
    LeaveOut,
}

impl EarlierThinking {
    /// The body to send, and the beta header it needs.
    pub(super) fn request(self, body: &Value) -> (Cow<'_, Value>, Option<&'static str>) {
        match self {
            Self::AsRecorded => (Cow::Borrowed(body), None),
            Self::DropChanged { .. } if thinks_adaptively(body) => {
                // An endpoint that checks signatures takes no block without one,
                // such as the empty block a tool turn gets for other services.
                let mut body = keeping(body, |block| {
                    !is_thinking(block)
                        || block["type"] == "redacted_thinking"
                        || block["signature"].is_string()
                });
                // The setting needs the type spelled out. It is what these
                // models do anyway when a request leaves `thinking` unsaid.
                body["thinking"]["type"] = json!("adaptive");
                body["thinking"]["block_binding"] =
                    json!({"prefix_mismatch_behavior": "drop_block"});
                (Cow::Owned(body), Some(BETA))
            }
            // With thinking off, the setting is an error of its own. Every
            // block goes, not only those that no longer match: one missing
            // from between two others is refused as well.
            Self::DropChanged { .. } | Self::LeaveOut => {
                let body = keeping(body, |block| !is_thinking(block));
                (Cow::Owned(body), None)
            }
        }
    }

    /// What to try next after `failure` answered the request `sent`, or `None`
    /// if the failure is something else or nothing is left to try.
    pub(super) fn after(self, failure: &Value, sent: &Value) -> Option<Self> {
        let message = failure["error"]["message"].as_str()?;
        let bad_request = message.starts_with("API error 400: ");
        match self {
            Self::AsRecorded => (bad_request && message.contains(REFUSAL) && sends_thinking(sent))
                .then_some(Self::DropChanged { proven: false }),
            // Thinking is off, so there was no setting to go without.
            Self::DropChanged { .. } if !carries_setting(sent) => None,
            // The first request with the setting: whatever the endpoint has
            // against it, in whatever words, the setting is what is new.
            Self::DropChanged { proven: false } => {
                (bad_request || message.starts_with("API error 422: ")).then_some(Self::LeaveOut)
            }
            // It worked before, so only an answer about it counts. The same
            // refusal means that the setting got lost on the way.
            Self::DropChanged { proven: true } => (bad_request
                && (message.contains(REFUSAL) || message.contains("block_binding")))
            .then_some(Self::LeaveOut),
            Self::LeaveOut => None,
        }
    }

    /// What to start the next request with, now that `sent` was accepted.
    pub(super) fn settled(self, sent: &Value) -> Self {
        match self {
            Self::DropChanged { .. } if carries_setting(sent) => Self::DropChanged { proven: true },
            other => other,
        }
    }
}

fn carries_setting(body: &Value) -> bool {
    body["thinking"].get("block_binding").is_some()
}

fn thinks_adaptively(body: &Value) -> bool {
    body.get("thinking")
        .is_none_or(|thinking| thinking["type"] == "adaptive")
}

fn is_thinking(block: &Value) -> bool {
    matches!(
        block["type"].as_str(),
        Some("thinking" | "redacted_thinking")
    )
}

fn sends_thinking(body: &Value) -> bool {
    body["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|message| message["content"].as_array())
        .flatten()
        .any(is_thinking)
}

/// The same request with only the content blocks that `keep` accepts. A message
/// left without any goes too.
fn keeping(body: &Value, keep: impl Fn(&Value) -> bool) -> Value {
    let mut body = body.clone();
    if let Some(messages) = body["messages"].as_array_mut() {
        messages.retain_mut(|message| {
            let Some(content) = message.get_mut("content").and_then(Value::as_array_mut) else {
                return true;
            };
            content.retain(&keep);
            !content.is_empty()
        });
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(thinking: Value) -> Value {
        let mut body = json!({"messages": [
            {"role": "user", "content": "plain text"},
            {"role": "assistant", "content": [
                {"type": "thinking", "thinking": "", "signature": "s"},
                {"type": "redacted_thinking", "data": "d"},
                {"type": "thinking", "thinking": ""},
                {"type": "text", "text": "answer"}]},
            {"role": "assistant", "content": [{"type": "thinking", "thinking": ""}]},
            {"role": "user", "content": [{"type": "text", "text": "next"}]},
        ]});
        if !thinking.is_null() {
            body["thinking"] = thinking;
        }
        body
    }

    #[test]
    fn only_thinking_leaves_the_request() {
        let recorded = body(Value::Null);
        let (sent, beta) = EarlierThinking::AsRecorded.request(&recorded);
        assert_eq!((sent.as_ref(), beta), (&recorded, None));

        let (sent, beta) = EarlierThinking::DropChanged { proven: false }.request(&recorded);
        assert_eq!(beta, Some(BETA));
        assert_eq!(sent["messages"].as_array().unwrap().len(), 3);
        assert_eq!(sent["messages"][0], recorded["messages"][0]);
        assert_eq!(
            sent["messages"][1]["content"],
            json!([
                {"type": "thinking", "thinking": "", "signature": "s"},
                {"type": "redacted_thinking", "data": "d"},
                {"type": "text", "text": "answer"},
            ])
        );

        let off = body(json!({"type": "disabled"}));
        for way in [
            EarlierThinking::DropChanged { proven: true },
            EarlierThinking::LeaveOut,
        ] {
            let (sent, beta) = way.request(&off);
            assert_eq!(beta, None);
            assert_eq!(sent["thinking"], off["thinking"]);
            assert_eq!(
                sent["messages"][1]["content"],
                json!([{"type": "text", "text": "answer"}])
            );
        }
    }

    #[test]
    fn only_a_refusal_leads_to_another_request() {
        let recorded = body(Value::Null);
        let refused = json!({"status": "error", "error": {
            "message": format!("API error 400: messages.1.content.0: {REFUSAL}.")}});
        for other in [
            json!({"status": "cancelled"}),
            json!({"status": "error", "error": {"message": "API error 400: prompt is too long"}}),
            json!({"status": "error", "error": {"message": format!("API error 529: {REFUSAL}")}}),
        ] {
            for way in [
                EarlierThinking::AsRecorded,
                EarlierThinking::DropChanged { proven: true },
                EarlierThinking::LeaveOut,
            ] {
                let (sent, _) = way.request(&recorded);
                assert_eq!(way.after(&other, &sent), None, "{way:?}: {other}");
            }
        }
        // Only the first request with the setting takes any bad request as an
        // answer to it.
        let first = EarlierThinking::DropChanged { proven: false };
        let (sent, _) = first.request(&recorded);
        for (failure, next) in [
            (json!({"status": "cancelled"}), None),
            (
                json!({"error": {"message": "API error 529: overloaded"}}),
                None,
            ),
            (
                json!({"error": {"message": "API error 422: unknown field"}}),
                Some(EarlierThinking::LeaveOut),
            ),
        ] {
            assert_eq!(first.after(&failure, &sent), next, "{failure}");
        }
        // Each step leads to the next, and the last one to none.
        let mut way = EarlierThinking::AsRecorded;
        let mut steps = 0;
        while let Some(next) = way.after(&refused, &way.request(&recorded).0) {
            way = next;
            steps += 1;
        }
        assert_eq!((way, steps), (EarlierThinking::LeaveOut, 2));
    }
}
