//! The environment of the programs a tool starts: the person's own, without the
//! keys Lattice itself uses.
//!
//! A command and everything it runs in turn — an installer's scripts, a
//! project's build steps — would otherwise be handed them, and one that prints
//! its environment puts them in the conversation. This keeps keys from being
//! passed along by accident. It does not isolate anything: a program can still
//! read what your account can read, the model catalog included.

/// Names the person passes on after all, for a project that calls a model
/// itself. Only the launch can set it.
const PASSED_ON: &str = "LATTICE_PASS_KEYS";

/// The variables to remove from a program about to be started. Asked each time,
/// because a model can be added while Lattice runs.
///
/// Names to remove, not an environment to start from: giving a program a whole
/// new environment makes the standard library fork this process, threads, locks
/// and memory included, where it can otherwise spawn directly.
pub fn withheld() -> Vec<String> {
    let passed_on = std::env::var(PASSED_ON).unwrap_or_default();
    let mut names = crate::models::withheld_from_commands();
    names.retain(|name| !passed_on.split(',').any(|passed| passed.trim() == name));
    names
}
