//! Model profiles: one model's temperament, as pure data.
//!
//! The third axis of a model call (dialect / endpoint / PROFILE). The files in
//! `profiles/` were canon that nothing read — a schema, a directory, and no
//! consumer. This makes them live for the one field that cannot be guessed
//! from anywhere else: which effort rungs a model actually has.
//!
//! Embedded with `include_str!` rather than read from disk, because a Lattice
//! binary is delivered as one file and a profile that only exists next to the
//! source tree would be missing exactly where it is needed. The files stay the
//! canon — the schema validates them, and this module is one line per file.
//!
//! Deliberately partial: `contextWindow` and `usageFields` still come from
//! `PresetConfig`, which is a wart. Moving them here is a behaviour change to
//! context budgeting and belongs in its own step, not smuggled into this one.

use serde_json::Value;

macro_rules! shipped {
    ($($model:literal),* $(,)?) => {
        &[$((
            $model,
            include_str!(concat!("../../../profiles/", $model, ".json")),
        )),*]
    };
}

/// Every profile shipped with the binary, as (model name, document). A file is
/// named after its model.
const EMBEDDED: &[(&str, &str)] = shipped![
    "claude-fable-5-2",
    "claude-haiku-5-5",
    "claude-opus-5-5",
    "claude-opus-5-6",
    "claude-sonnet-5",
    "claude-sonnet-5-5",
    "claude-sonnet-5-6",
    "deepseek-flash",
    "deepseek-v4-flash",
    "deepseek-v4-pro",
    "gemini-3.8-flash",
    "gemini-4-carbon",
    "gemini-4-neon",
    "glm-5.3-flash",
    "glm-5.4",
    "gpt-6-luna",
    "gpt-6.1-terra",
    "gpt-6.2-sol",
    "gpt-6.3-astra",
    "grok-4.7",
    "kimi-k3.1-pro",
    "MiniMax-M4",
    "qwen4-max",
];

/// The profile for a model, if one ships with this binary. Where its numbers
/// come from is for whoever maintains the file, and is not in it.
pub fn lookup(model: &str) -> Option<Value> {
    let (_, text) = EMBEDDED.iter().find(|(name, _)| *name == model)?;
    let mut profile: Value = serde_json::from_str(text).ok()?;
    profile.as_object_mut()?.remove("source");
    Some(profile)
}

/// A model's total context window in tokens — `None` when no profile ships
/// for it.
///
/// None is not a failure and must not become a default: a budget computed
/// against a guessed window is worse than no budgeting, because it fires
/// confidently at the wrong moment. A caller with nothing to go on keeps what
/// it had.
pub fn context_window(model: &str) -> Option<u64> {
    window_of(&lookup(model)?)
}

/// How this model's provider NAMES the usage numbers, as canonical role →
/// native field. Empty when unknown, and each consumer keeps its own default.
pub fn usage_fields(model: &str) -> serde_json::Map<String, Value> {
    lookup(model).map(|p| usage_of(&p)).unwrap_or_default()
}

/// A model's effort rungs, weakest first — empty when unknown.
///
/// Empty is not a failure: it means "nothing declared", and each dialect falls
/// back to its own defaults. Guessing a ladder for an unknown model would aim
/// every request on it wrongly and silently.
pub fn effort_rungs(model: &str) -> Vec<String> {
    lookup(model).map(|p| rungs_of(&p)).unwrap_or_default()
}

// The same three questions asked of a profile DOCUMENT rather than of a model
// name, because a profile no longer only comes from this binary: a catalog
// entry may carry its own, for a model nothing here has ever heard of. Same
// reading either way — one shape, one set of readers.

pub fn window_of(profile: &Value) -> Option<u64> {
    profile.get("contextWindow")?.as_u64()
}

/// The most this model will produce in one reply.
///
/// Shipped in every profile and read by nobody, so every call went out with
/// the adapter's fallback of 4096 — and with thinking on, where the budget
/// counts the thought as well as the answer, a long turn hit that ceiling and
/// came back truncated. A model that says it can write 64k should be allowed
/// to.
pub fn max_output_of(profile: &Value) -> Option<u64> {
    profile.get("maxOutputTokens")?.as_u64()
}

/// Can this model be sent images?
///
/// A property of the MODEL, so it is asked of the profile and not of the
/// dialect or the endpoint: one dialect speaks to models that can and models
/// that cannot, and it is swapping the model that changes the answer.
///
/// Unknown reads as NO. The two failures are not symmetric: refusing to attach
/// an image the model could have read costs a person one retry, while sending
/// one it cannot read costs a rejected call in the middle of a turn.
pub fn accepts_images_of(profile: &Value) -> bool {
    profile
        .get("acceptsImages")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// …asked of a model name, for the profiles this binary ships.
pub fn accepts_images(model: &str) -> bool {
    lookup(model).is_some_and(|p| accepts_images_of(&p))
}

pub fn usage_of(profile: &Value) -> serde_json::Map<String, Value> {
    profile
        .get("usageFields")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

pub fn rungs_of(profile: &Value) -> Vec<String> {
    profile
        .get("effort")
        .and_then(Value::as_array)
        .map(|words| {
            words
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every shipped profile must parse and satisfy the shape its consumers
    /// assume. A profile is data, so this IS its inspection — there is no
    /// exam to fail at boot.
    #[test]
    fn every_shipped_profile_parses_and_names_its_model() {
        for (name, text) in EMBEDDED {
            let profile: Value = serde_json::from_str(text)
                .unwrap_or_else(|e| panic!("{name} is not valid JSON: {e}"));
            assert_eq!(
                profile["model"], *name,
                "a profile's file name and its `model` field must agree"
            );
        }
    }

    /// The rungs must be words the ruler knows, or nearest-matching silently
    /// skips them and the model looks like it has fewer settings than it does.
    #[test]
    fn declared_rungs_are_words_the_ruler_knows() {
        use crate::components::model_common::RUNGS;
        for (name, _) in EMBEDDED {
            for word in effort_rungs(name) {
                assert!(
                    RUNGS.contains(&word.as_str()) || word == "none",
                    "{name} declares {word:?}, which is not on the ruler"
                );
            }
        }
    }

    /// Without a window the gate cannot budget, without an output limit a reply
    /// is cut at the adapter's fallback, and without the word on images none can
    /// be attached.
    #[test]
    fn every_shipped_profile_states_the_limits_of_its_model() {
        for (name, _) in EMBEDDED {
            let profile = lookup(name).unwrap();
            let window = window_of(&profile).unwrap();
            let output = max_output_of(&profile).unwrap();
            assert!(0 < output && output < window, "{name} leaves no input");
            assert!(profile["acceptsImages"].is_boolean(), "{name}");
            assert!(!rungs_of(&profile).is_empty(), "{name}");
        }
        assert_eq!(context_window("claude-sonnet-5"), Some(1_000_000));
        assert!(accepts_images("claude-sonnet-5"));
        assert!(!accepts_images("deepseek-v4-pro"));
    }

    /// One model is served in several formats, each with names of its own for
    /// the counts. So a profile names them only where the model has one format,
    /// or its service another name than the format; see `Entry::usage_fields`.
    #[test]
    fn a_profile_that_names_usage_fields_names_the_input() {
        for (name, _) in EMBEDDED {
            let fields = usage_fields(name);
            assert!(fields.is_empty() || fields.contains_key("input"), "{name}");
        }
        assert_eq!(usage_fields("deepseek-v4-flash")["input"], "prompt_tokens");
    }

    /// Numbers go out of date. Who looks at them next has to know the page.
    #[test]
    fn a_profile_says_where_its_numbers_are_from_and_nobody_else_sees_it() {
        for (name, text) in EMBEDDED {
            let document: Value = serde_json::from_str(text).unwrap();
            // Older than the field, and still without it
            if *name != "claude-sonnet-5" {
                let source = &document["source"];
                assert!(source["urls"][0].is_string(), "{name}");
                assert!(source["read"].is_string(), "{name}");
            }
            assert!(lookup(name).unwrap().get("source").is_none(), "{name}");
        }
    }

    /// Silence is NO. Offering to attach an image to a model that cannot read
    /// one trades a person's retry for a call rejected mid-turn.
    #[test]
    fn a_model_that_does_not_say_is_taken_as_unable() {
        assert!(!accepts_images("some-model-nobody-shipped"));
        assert!(!accepts_images_of(&serde_json::json!({"model": "x"})));
    }

    #[test]
    fn an_unknown_model_declares_nothing_rather_than_a_guess() {
        assert!(effort_rungs("some-model-nobody-shipped").is_empty());
        assert!(lookup("some-model-nobody-shipped").is_none());
        // A guessed window budgets confidently at the wrong moment, which is
        // worse than not budgeting at all
        assert!(context_window("some-model-nobody-shipped").is_none());
        assert!(usage_fields("some-model-nobody-shipped").is_empty());
    }
}
