//! Where a request marks its conversation for the prompt cache.
//!
//! The model answers a turn with a request for every round of tool calls, and
//! each carries the whole conversation. What the cache holds of it costs a
//! fraction of the price:
//! <https://platform.claude.com/docs/en/build-with-claude/prompt-caching>.

use serde_json::{json, Value};

use super::super::model_compat::caches_conversation;
use super::earlier_thinking::sends;

/// An entry is written only where a marker is, and a marker finds the entries
/// of the 19 blocks before it. So the end of the conversation is marked, for
/// the next request to find, and the place where the last request ended, to
/// find what that one wrote however many results have come in since. With the
/// system prompt that is three markers; a request may have four. A loop that
/// places markers in its own messages knows better.
pub(super) fn mark_conversation(body: &mut Value, base_url: &str) {
    let model = body["model"].as_str().unwrap_or_default();
    if !caches_conversation(base_url, model) || sends(body, is_marked) {
        return;
    }
    let Some(messages) = body["messages"].as_array_mut() else {
        return;
    };
    let answer = messages.iter().rposition(|m| m["role"] == "assistant");
    let (before, since) = messages.split_at_mut(answer.unwrap_or(0));
    for messages in [before, since] {
        if let Some(block) = last_block(messages) {
            block["cache_control"] = json!({"type": "ephemeral"});
        }
    }
}

/// The last block from the person or a tool that can take a marker. Empty text
/// cannot. A message in plain text is a reminder that no later request repeats.
fn last_block(messages: &mut [Value]) -> Option<&mut Value> {
    messages
        .iter_mut()
        .rev()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["content"].as_array_mut())
        .flat_map(|content| content.iter_mut().rev())
        .find(|block| block["type"] != "text" || block["text"] != "")
}

pub(super) fn is_marked(block: &Value) -> bool {
    block.get("cache_control").is_some()
}

/// Take the markers of [`mark_conversation`] away again.
pub(super) fn unmark_conversation(body: &mut Value) {
    let messages = body["messages"].as_array_mut().into_iter().flatten();
    let blocks = messages.filter_map(|message| message["content"].as_array_mut());
    for block in blocks.flatten() {
        if let Some(fields) = block.as_object_mut() {
            fields.remove("cache_control");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked(messages: Value) -> Vec<String> {
        let original = json!({"system": [{"text": "s"}], "messages": messages});
        let mut body = original.clone();
        mark_conversation(&mut body, "https://api.anthropic.com");
        let mut found = Vec::new();
        for (at, message) in body["messages"].as_array().unwrap().iter().enumerate() {
            for (index, block) in message["content"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
            {
                if is_marked(block) {
                    assert_eq!(block["cache_control"], json!({"type": "ephemeral"}));
                    found.push(format!("{at}.{index}"));
                }
            }
        }
        unmark_conversation(&mut body);
        assert_eq!(body, original);
        found
    }

    #[test]
    fn the_end_and_the_end_of_the_last_request_are_marked() {
        let text = |text: &str| json!({"type": "text", "text": text});
        let image = json!({"type": "image", "source": {}});
        let said = |content: Value| json!({"role": "user", "content": content});
        let answer = json!({"role": "assistant", "content": [text("answer")]});
        let result = json!({"type": "tool_result", "tool_use_id": "a", "content": ""});

        for (messages, expected) in [
            (json!([said(json!([text("one")]))]), vec!["0.0"]),
            (
                json!([
                    said(json!([text("one")])),
                    answer,
                    said(json!([result, result])),
                    answer,
                    said(json!([result])),
                    said(json!([image, text("two")])),
                ]),
                vec!["2.1", "5.1"],
            ),
            // A picture without a word: the text beside it is empty.
            (json!([said(json!([image, text("")]))]), vec!["0.0"]),
            // A reminder is not repeated, so its place is not worth a marker.
            (
                json!([said(json!([text("one")])), answer, said(json!("finish"))]),
                vec!["0.0"],
            ),
            (
                json!([
                    said(json!([text("one")])),
                    answer,
                    said(json!([result])),
                    said(json!("finish"))
                ]),
                vec!["0.0", "2.0"],
            ),
            (json!([said(json!("plain"))]), vec![]),
        ] {
            assert_eq!(marked(messages.clone()), expected, "{messages}");
        }
    }

    #[test]
    fn some_conversations_stay_as_they_are() {
        let text = json!({"type": "text", "text": "one"});
        let own = json!({"type": "text", "text": "own", "cache_control": {"ttl": "1h"}});
        let body = |model: &str, content: Value| json!({"model": model, "messages": [{"role": "user", "content": content}]});
        for (base, original) in [
            (
                "https://openrouter.ai/api",
                body("google/gemini-3-pro", json!([text])),
            ),
            (
                "https://api.anthropic.com",
                body("claude-sonnet-5", json!([own, text])),
            ),
        ] {
            let mut body = original.clone();
            mark_conversation(&mut body, base);
            assert_eq!(body, original);
        }
    }
}
