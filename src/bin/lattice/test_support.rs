//! Process isolation for tests that read launch configuration or construct hosts.
//! Changing HOME in a parallel test process can redirect somebody else's writes.

#[path = "../../../tests/common/own_home.rs"]
mod own_home;
pub(crate) use own_home::ran_in_own_home;

/// Run `test` in a child process with a temporary home and an empty working
/// directory.
pub(crate) fn isolated(test: impl FnOnce()) {
    if ran_in_own_home() {
        return;
    }
    // This process runs nothing else, so its working directory is free to move.
    let workspace = tempfile::tempdir().unwrap();
    std::env::set_current_dir(workspace.path()).unwrap();
    test();
}

/// Stop a test that looks up the default home while sharing the process, and
/// so the real `HOME`, with others. Ledgers live there: reading them would open
/// the private conversations of whoever runs the tests.
pub(crate) fn assert_own_home() {
    assert!(
        std::env::var_os(own_home::CHILD).is_some(),
        "this test looked up the default home directory: \
         give the code a temporary path, or run the test with `isolated`"
    );
}
