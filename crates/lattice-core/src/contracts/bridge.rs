//! Which versions and optional parts of the protocol for components in a
//! process of their own this core speaks (docs/contracts/06).
//!
//! A version changes only when an existing line changes its meaning. New lines
//! come as features instead: a component declares those it uses, the core
//! answers in `hello` with those it supports, and neither side sends a line of
//! a feature the other does not have.

use super::component::ComponentManifest;

/// The version of a component whose manifest does not name one
pub const DEFAULT_VERSION: u32 = 1;
pub const VERSIONS: &[u32] = &[1];
pub const FEATURES: &[&str] = &[HISTORY_READ];
/// The component may ask for events of its stream, and of the streams it may
/// observe, with `read` lines.
pub const HISTORY_READ: &str = "history.read";

/// Why this core cannot talk to the component, if it cannot.
pub fn unsupported(manifest: &ComponentManifest) -> Option<String> {
    let version = manifest.bridge.unwrap_or(DEFAULT_VERSION);
    (!VERSIONS.contains(&version)).then(|| {
        let known: Vec<String> = VERSIONS.iter().map(|v| format!("v{v}")).collect();
        format!(
            "speaks bridge protocol v{version}, but this core supports only {}",
            known.join(", ")
        )
    })
}

/// The features both sides have. One that only the component knows is not an
/// error: it has to work without.
pub fn shared_features(manifest: &ComponentManifest) -> Vec<String> {
    shared(&manifest.bridge_features, FEATURES)
}

fn shared(declared: &[String], supported: &[&str]) -> Vec<String> {
    let known = supported
        .iter()
        .filter(|name| declared.iter().any(|d| d == *name));
    known.map(|name| name.to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_features_of_both_sides_are_shared() {
        let declared = ["later", "b", "a", "b"].map(String::from);
        assert_eq!(shared(&declared, &["a", "b", "c"]), ["a", "b"]);
        assert!(shared(&[], &["a"]).is_empty());
    }
}
