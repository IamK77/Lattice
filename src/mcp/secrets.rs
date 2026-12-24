//! Values that must not get into a record or onto a screen: what the variables
//! held that a person named for a server.

use serde_json::Value;

use crate::kernel::log::REDACTED;

/// They are replaced as they are. One that the server gives back in another
/// encoding is not recognized.
#[derive(Clone, Debug, Default)]
pub(crate) struct Secrets(Vec<String>);

impl Secrets {
    /// Shorter ones are left alone: they would be found in ordinary words.
    const SHORTEST: usize = 6;

    pub fn new(mut values: Vec<String>) -> Self {
        // A line end after a key is lost on the way, in a header for one
        for value in &mut values {
            *value = value.trim().to_owned();
        }
        values.retain(|value| value.len() >= Self::SHORTEST);
        // One may be the beginning of another
        values.sort_by_key(|value| std::cmp::Reverse(value.len()));
        Self(values)
    }

    pub fn cover(&self, text: &str) -> String {
        let cover = |text: String, secret: &String| text.replace(secret.as_str(), REDACTED);
        self.0.iter().fold(text.to_string(), cover)
    }

    /// In every string, before quotes and line ends in it are written out.
    pub fn cover_all(&self, value: Value) -> Value {
        match value {
            Value::String(text) => Value::String(self.cover(&text)),
            Value::Array(items) => {
                let items = items.into_iter().map(|item| self.cover_all(item));
                Value::Array(items.collect())
            }
            Value::Object(fields) => {
                let cover =
                    |(name, value): (String, Value)| (self.cover(&name), self.cover_all(value));
                Value::Object(fields.into_iter().map(cover).collect())
            }
            other => other,
        }
    }

    /// In a file, whatever else is in it. None if there is nothing to cover.
    pub fn cover_bytes(&self, bytes: &[u8]) -> Option<Vec<u8>> {
        let mut covered = Vec::new();
        let mut rest = bytes;
        while !rest.is_empty() {
            let secret = self
                .0
                .iter()
                .find(|value| rest.starts_with(value.as_bytes()));
            let (end, put) = match secret {
                Some(value) => (value.len(), REDACTED.as_bytes()),
                None => (1, &rest[..1]),
            };
            covered.extend_from_slice(put);
            rest = &rest[end..];
        }
        (covered != bytes).then_some(covered)
    }

    pub fn are_in(&self, value: &Value) -> bool {
        self.cover_all(value.clone()) != *value
    }
}
