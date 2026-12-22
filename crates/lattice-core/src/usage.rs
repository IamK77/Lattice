//! What the numbers in a provider's usage report mean.
//!
//! The formats name them differently, and they disagree about the input. In the
//! OpenAI and Google formats it contains what came from the prompt cache. In
//! the Anthropic format it does not: the parts read from and written to the
//! cache are counted beside it, and the three add up to the request
//! (<https://platform.claude.com/docs/en/build-with-claude/prompt-caching#tracking-cache-performance>).
//! Services that offer the Anthropic format, DeepSeek, MiniMax and Alibaba
//! Cloud among them, document the same.
//!
//! The context gate decides by these numbers and an interface shows them, so
//! both read them here.

use serde_json::{Map, Value};

/// The counts of one call, `None` where the report does not say.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub input: Option<u64>,
    pub cached: Option<u64>,
    pub written: Option<u64>,
    pub output: Option<u64>,
    pub reasoning: Option<u64>,
    /// `input` leaves out `cached` and `written`.
    cache_apart: bool,
}

/// All the input of a call, from the cache or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WholeInput {
    pub tokens: u64,
    /// False for a lower bound, because a part was not reported.
    pub complete: bool,
}

impl Counts {
    /// `named` is what the model's profile calls the numbers (`usageFields`).
    /// The names the formats use stand in for one that is missing or zero.
    pub fn read(usage: &Value, named: &Map<String, Value>) -> Self {
        let at = |path: &str| -> Option<u64> {
            path.split('.')
                .try_fold(usage, |value, key| value.get(key))?
                .as_u64()
        };
        let get = |role: &str, known: &[&str]| -> Option<u64> {
            let declared = named.get(role).and_then(Value::as_str).and_then(at);
            declared
                .filter(|count| *count > 0)
                .or_else(|| known.iter().filter_map(|path| at(path)).find(|n| *n > 0))
                .or(declared)
                .or_else(|| known.iter().find_map(|path| at(path)))
        };
        // Only the Anthropic format has these two beside `input_tokens`. A
        // gateway may add them to an OpenAI report, whose input is complete.
        let cache_apart = (at("cache_read_input_tokens").is_some()
            || at("cache_creation_input_tokens").is_some())
            && usage.get("prompt_tokens").is_none()
            && usage.get("input_tokens_details").is_none();
        Self {
            input: get(
                "input",
                &["input_tokens", "prompt_tokens", "total_input_tokens"],
            ),
            cached: get(
                "cacheRead",
                &[
                    "cache_read_input_tokens",
                    "prompt_cache_hit_tokens",
                    "prompt_tokens_details.cached_tokens",
                    "input_tokens_details.cached_tokens",
                    "total_cached_tokens",
                ],
            ),
            written: get("cacheWrite", &["cache_creation_input_tokens"]),
            output: get(
                "output",
                &["output_tokens", "completion_tokens", "total_output_tokens"],
            ),
            reasoning: get(
                "reasoning",
                &[
                    "completion_tokens_details.reasoning_tokens",
                    "output_tokens_details.reasoning_tokens",
                ],
            ),
            cache_apart,
        }
    }

    /// How much of the context window the request took, or `None` if nothing
    /// in the report says.
    pub fn whole_input(&self) -> Option<WholeInput> {
        let written = self.written.filter(|_| self.cache_apart);
        self.input.or(self.cached).or(written)?;
        let input = self.input.unwrap_or(0);
        let cached = self.cached.unwrap_or(0);
        let total = if self.cache_apart {
            input
                .checked_add(cached)
                .and_then(|sum| sum.checked_add(written.unwrap_or(0)))
        } else {
            Some(input.max(cached))
        };
        Some(WholeInput {
            tokens: total.unwrap_or(u64::MAX),
            complete: self.input.is_some() && total.is_some(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn whole(usage: Value) -> Option<(u64, bool)> {
        let counts = Counts::read(&usage, &Map::new());
        counts.whole_input().map(|all| (all.tokens, all.complete))
    }

    #[test]
    fn every_format_counts_the_cache_once() {
        for (format, usage) in [
            (
                "Anthropic Messages",
                json!({"input_tokens": 50, "cache_read_input_tokens": 900,
                       "cache_creation_input_tokens": 50,
                       "cache_creation": {"ephemeral_5m_input_tokens": 50}}),
            ),
            (
                "Alibaba Cloud Messages, which repeats the cached part",
                json!({"input_tokens": 50, "cache_read_input_tokens": 900,
                       "cache_creation_input_tokens": 50,
                       "prompt_tokens_details": {"cached_tokens": 900}}),
            ),
            (
                "Chat Completions",
                json!({"prompt_tokens": 1000, "prompt_tokens_details": {"cached_tokens": 900}}),
            ),
            (
                "DeepSeek Chat Completions",
                json!({"prompt_tokens": 1000, "prompt_cache_hit_tokens": 900,
                       "prompt_cache_miss_tokens": 100}),
            ),
            (
                "Chat Completions from a gateway in front of Claude",
                json!({"prompt_tokens": 1000, "prompt_tokens_details": {"cached_tokens": 900},
                       "cache_read_input_tokens": 900, "cache_creation_input_tokens": 50}),
            ),
            (
                "Responses",
                json!({"input_tokens": 1000, "input_tokens_details": {"cached_tokens": 900}}),
            ),
            (
                "Responses from a gateway in front of Claude",
                json!({"input_tokens": 1000, "input_tokens_details": {"cached_tokens": 900},
                       "cache_read_input_tokens": 900}),
            ),
            (
                "Google Interactions",
                json!({"total_input_tokens": 1000, "total_cached_tokens": 900}),
            ),
        ] {
            assert_eq!(whole(usage), Some((1000, true)), "{format}");
        }
    }

    #[test]
    fn a_partial_report_is_a_lower_bound() {
        assert_eq!(whole(json!({"output_tokens": 5})), None);
        assert_eq!(whole(json!(null)), None);
        assert_eq!(whole(json!({"input_tokens": 0})), Some((0, true)));
        for part in ["cache_read_input_tokens", "cache_creation_input_tokens"] {
            assert_eq!(whole(json!({(part): 10})), Some((10, false)));
        }
        let most = json!({"input_tokens": u64::MAX, "cache_read_input_tokens": 1});
        assert_eq!(whole(most), Some((u64::MAX, false)));
    }

    #[test]
    fn names_from_a_profile_come_first() {
        let named = json!({"input": "deep.input", "cacheRead": "hits"});
        let read = |usage: Value| Counts::read(&usage, named.as_object().unwrap());
        let own = read(json!({"deep": {"input": 7}, "hits": 3, "input_tokens": 1}));
        assert_eq!((own.input, own.cached), (Some(7), Some(3)));
        // A model served through another format than its profile is written for.
        let other = read(json!({"input_tokens": 4, "cache_read_input_tokens": 6}));
        assert_eq!(other.whole_input().unwrap().tokens, 10);
    }
}
