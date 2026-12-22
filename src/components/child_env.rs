//! The environment of the programs a tool starts: the person's own, without the
//! keys Lattice itself uses.
//!
//! A command and everything it runs in turn — an installer's scripts, a
//! project's build steps — would otherwise be handed them, and one that prints
//! its environment puts them in the conversation. This keeps keys from being
//! passed along by accident. It does not isolate anything: a program can still
//! read what your account can read, the model catalog included.

use std::ffi::OsString;

/// Names the person passes on after all, for a project that calls a model
/// itself. Only the launch can set it.
const PASSED_ON: &str = "LATTICE_PASS_KEYS";

/// What a program about to be started gets. Built each time, because a model
/// can be added while Lattice runs.
pub fn inherited() -> Vec<(OsString, OsString)> {
    // The copy comes first. A key's name is noted before its variable is set,
    // so whatever key is in the copy is on the list by the time that is read.
    let environment: Vec<_> = std::env::vars_os().collect();
    let keys = crate::models::withheld_from_commands();
    let passed_on = std::env::var(PASSED_ON).unwrap_or_default();
    let withheld = |name: &str| {
        keys.iter().any(|key| key == name) && !passed_on.split(',').any(|key| key.trim() == name)
    };
    environment
        .into_iter()
        .filter(|(name, _)| !name.to_str().is_some_and(withheld))
        .collect()
}
