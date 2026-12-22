//! A home directory of its own for a test, by running the test in a child process.
//!
//! Some product code finds the user's files through `HOME` and takes no path:
//! prompt sections, the model catalog, installed components. Changing `HOME`
//! inside a test process would redirect every test running beside it, so a test
//! that reaches such code starts itself again with a temporary one. Code that
//! does take a path should be given one instead.

/// Names the test the child was started for.
pub const CHILD: &str = "LATTICE_PRIVATE_TEST";

/// Run the calling test in a child process with a temporary home. It keeps the
/// working directory, and of the environment only a minimal `PATH`.
///
/// True in the parent, once the child has passed: there is nothing left to do.
/// False in the child, which goes on with the test:
///
/// ```ignore
/// if ran_in_own_home() {
///     return;
/// }
/// ```
pub fn ran_in_own_home() -> bool {
    let name = std::thread::current()
        .name()
        .expect("called from a named test thread")
        .to_string();
    if std::env::var(CHILD).as_deref() == Ok(name.as_str()) {
        return false;
    }
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let temporary = root.path().join("tmp");
    for path in [&home, &temporary] {
        std::fs::create_dir_all(path).unwrap();
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name, "--nocapture"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &home)
        .env("TMPDIR", &temporary)
        .env(CHILD, &name)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "isolated {name} failed ({status}):\n{stdout}\n{stderr}",
        status = output.status,
        stdout = String::from_utf8_lossy(&output.stdout),
        stderr = String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"),
        "the child must execute its test, not merely exit successfully"
    );
    true
}
