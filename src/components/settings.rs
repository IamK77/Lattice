//! What an assembly says about one component, read into a type.
//!
//! A setting that is misspelled or of the wrong kind is an error, never a
//! default: `"root": 5` would otherwise lift the very restriction it was
//! written for.

use serde::de::{DeserializeOwned, IgnoredAny};
use serde_json::Value;

/// A setting that somebody else reads, or that is only accepted.
pub(super) type NotOurs = Option<IgnoredAny>;

pub(super) fn read<T: DeserializeOwned + Default>(config: Option<&Value>) -> Result<T, String> {
    match config {
        None | Some(Value::Null) => Ok(T::default()),
        Some(config) => T::deserialize(config).map_err(|error| named::<T>(config, &error)),
    }
}

/// The error, with the setting it is about: serde names only an unknown one.
fn named<T: DeserializeOwned>(config: &Value, error: &serde_json::Error) -> String {
    let settings = config.as_object().into_iter().flatten();
    let wrong = settings.into_iter().find_map(|(name, value)| {
        let alone = serde_json::json!({ name: value });
        T::deserialize(&alone).err().map(|error| (name, error))
    });
    match wrong {
        Some((name, error)) => format!("`{name}`: {error}"),
        None => error.to_string(),
    }
}

/// The answer to every call of a component whose settings could not be read.
pub(super) fn refusal(component: &str, problem: &str) -> Value {
    serde_json::json!({"status": "error", "error": {
        "code": "tool.misconfigured",
        "message": format!(
            "`{component}` does nothing until its settings in the assembly are corrected: \
             {problem}. Tell the user."
        ),
        "blame": "environment", "retryable": false, "transient": false,
    }})
}
