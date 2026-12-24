//! The output limit for a service that counts it toward the context window.
//!
//! Such a service refuses a request when its input and its output limit do not
//! fit into the window together. DeepSeek does, with a limit of 393,216 tokens
//! in a window of 1,048,576, so it refuses long before a summary is due. Its
//! documentation does not say so; people report it:
//! <https://github.com/can1357/oh-my-pi/issues/13135>.
//!
//! Nothing changes until a service refuses a request in these words, which are
//! OpenAI's. From then on, each request asks for what its own input leaves room
//! for: less while the conversation grows, and more again after a summary.
use serde_json::Value;

/// A reply cut off this early says less than the refusal does.
const LEAST: u64 = 1024;

/// What the service counts, and the size of one input it has counted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Shared {
    window: u64,
    input: u64,
    bytes: u64,
}

impl Shared {
    /// Reads the refusal of `body`, for example "This model's maximum context
    /// length is 1048576 tokens. However, you requested 1050387 tokens (666387
    /// in the messages, 384000 in the completion)." Everything besides the
    /// completion is input. It has to be the limit of this request, or the words
    /// are about something else.
    pub fn told_by(failure: &Value, body: &Value) -> Option<Self> {
        let message = failure["error"]["message"].as_str()?;
        let number = |before: &str| -> Option<u64> {
            let (_, rest) = message.split_once(before)?;
            let (number, _) = rest.split_once(" tokens")?;
            number.parse().ok()
        };
        let limit = body["max_tokens"].as_u64()?;
        let refused = message.starts_with("API error 400: ")
            && message.contains(&format!(" {limit} in the completion"));
        let window = number("maximum context length is ").filter(|_| refused)?;
        let input = number("you requested ")?.checked_sub(limit)?;
        let bytes = size(body);
        Some(Self {
            window,
            input,
            bytes,
        })
    }

    /// The limit for `body`, of at most `most`: half of the room that is left.
    /// The other half is for what was added since an input was last counted.
    ///
    /// A shorter request than that one has less input, in proportion. A longer
    /// one is not taken to have more: pictures take many bytes and few tokens.
    /// With hardly any room it is `most`, and the service says what is wrong.
    pub fn limit(&self, body: &Value, most: u64) -> u64 {
        let part = u128::from(self.input) * u128::from(size(body).min(self.bytes));
        let input = u64::try_from(part / u128::from(self.bytes)).unwrap_or(self.input);
        match self.window.saturating_sub(input) / 2 {
            half if half < LEAST => most,
            half => half.min(most),
        }
    }

    /// The service has counted the input of `body`.
    pub fn counted(&mut self, input: u64, body: &Value) {
        self.input = input;
        self.bytes = size(body);
    }
}

/// Never nothing, not even for an empty body.
fn size(body: &Value) -> u64 {
    body.to_string().len() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn body(limit: u64, text: usize) -> Value {
        json!({"max_tokens": limit, "messages": "x".repeat(text)})
    }

    fn refusal(window: u64, input: u64, limit: u64) -> String {
        let all = input + limit;
        format!("API error 400: {{\"error\":{{\"message\":\"This model's maximum context length is {window} tokens. However, you requested {all} tokens ({input} in the messages, {limit} in the completion). Please reduce the length of the messages or completion.\"}}}}")
    }

    fn told(message: &str, body: &Value) -> Option<Shared> {
        Shared::told_by(&json!({"error": {"message": message}}), body)
    }

    #[test]
    fn a_refused_request_asks_for_half_of_what_is_left() {
        for (window, input, limit, next) in [
            (1_048_576, 666_387, 384_000, 191_094),
            (4097, 260, 4096, 1918),
            (4096, 2048, 4096, 1024),
            // Hardly any room, or none: nothing smaller to ask for
            (4096, 2049, 4096, 4096),
            (4096, 5000, 4096, 4096),
        ] {
            let body = body(limit, 1000);
            let shared = told(&refusal(window, input, limit), &body).unwrap();
            assert_eq!(shared.limit(&body, limit), next, "{input} of {window}");
        }
        // Tools can be counted apart from the messages.
        let body = body(4096, 1000);
        let apart = "API error 400: maximum context length is 16385 tokens. However, you requested 18096 tokens (9000 in the messages, 5000 in the functions, and 4096 in the completion).";
        let shared = told(apart, &body).unwrap();
        assert_eq!(shared.limit(&body, 4096), (16_385 - 14_000) / 2);
    }

    #[test]
    fn the_limit_follows_the_input() {
        let most = 16_384;
        let long = body(most, 100_000);
        let mut shared = told(&refusal(32_768, 20_000, most), &long).unwrap();
        assert_eq!(shared.limit(&long, most), 6384);
        // One picture more, and the service has not counted it yet
        assert_eq!(shared.limit(&body(most, 900_000), most), 6384);
        shared.counted(26_000, &body(most, 130_000));
        assert_eq!(shared.limit(&body(most, 131_000), most), 3384);
        // After a summary there is room again, before anything is counted.
        let limit = shared.limit(&body(most, 13_000), most);
        assert!((15_000..15_200).contains(&limit), "{limit}");
        shared.counted(300, &body(most, 1300));
        assert_eq!(shared.limit(&body(most, 1300), 4096), 4096);
    }

    #[test]
    fn other_refusals_are_not_about_the_limit() {
        let body = body(4096, 1000);
        let words = refusal(4096, 100, 4096);
        assert!(told(&words, &body).is_some());
        for other in [
            words.replace("400", "429"),
            words.replace("maximum context length", "limit"),
            words.replace("you requested", "there were"),
            words.replace("4096 tokens. H", "4k tokens. H"),
            // Quoted from another request
            words.replace("4096 in the completion", "512 in the completion"),
            words.replace("4096 in the completion", "14096 in the completion"),
            // Numbers that cannot be
            words.replace("requested 4196", "requested 4095"),
            words.replace("is 4096", "is 99999999999999999999"),
            "API error 400: prompt is too long".to_string(),
        ] {
            assert_eq!(told(&other, &body), None, "{other}");
        }
        let cancelled = json!({"status": "cancelled"});
        assert_eq!(Shared::told_by(&cancelled, &body), None);
    }
}
