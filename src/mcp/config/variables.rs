//! `${NAME}` in an entry of `mcp.json`.

use std::collections::BTreeSet;

use serde_json::json;

use super::PASSED_ON;

/// The variables a text names. Another form of `${…}` is an error, because it
/// means something elsewhere and would be sent as it stands here.
pub(super) fn names(text: &str) -> Result<Vec<&str>, String> {
    let mut names = Vec::new();
    let mut rest = text;
    while let Some((_, after)) = rest.split_once("${") {
        let Some((name, after)) = after.split_once('}') else {
            return Err("`${` has no `}`".into());
        };
        let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
        if name.is_empty()
            || !name.chars().all(word)
            || name.starts_with(|c: char| c.is_ascii_digit())
        {
            return Err(format!(
                "`${{{name}}}` is not understood. Only `${{NAME}}` is, without a default value"
            ));
        }
        names.push(name);
        rest = after;
    }
    Ok(names)
}

/// The text with the variables filled in. What they held is added to `held`,
/// except for those that every server is given anyway.
pub(super) fn fill(text: &str, held: &mut BTreeSet<String>) -> Result<String, String> {
    let mut filled = String::new();
    let mut rest = text;
    for name in names(text)? {
        if holds_a_key_of_ours(name) {
            return Err(format!(
                "`${{{name}}}` holds a key that Lattice itself uses. If this server is to have \
                 it, put it into a variable with another name"
            ));
        }
        let value = std::env::var(name).unwrap_or_default();
        if value.is_empty() {
            return Err(format!("the variable {name} is not set"));
        }
        let (before, after) = rest.split_once("${").expect("counted above");
        filled.push_str(before);
        filled.push_str(&value);
        rest = after.split_once('}').expect("counted above").1;
        if !PASSED_ON.contains(&name) {
            held.insert(value);
        }
    }
    filled.push_str(rest);
    Ok(filled)
}

/// Of a model, or of the web search.
fn holds_a_key_of_ours(name: &str) -> bool {
    let config = json!({
        "backend": std::env::var("LATTICE_SEARCH").ok(),
        "apiKeyEnv": std::env::var("LATTICE_SEARCH_KEY_ENV").ok(),
    });
    let search = crate::components::web_search::key_env(Some(&config));
    // The model's may be chosen for this start only, and in no catalog
    let model = std::env::var("LATTICE_API_KEY_ENV").ok();
    [search, model]
        .iter()
        .any(|key| key.as_deref() == Some(name))
        || crate::models::withheld_from_commands()
            .iter()
            .any(|key| key == name)
}
