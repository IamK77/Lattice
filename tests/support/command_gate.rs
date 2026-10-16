// A FIFO, not elapsed time, holds the command until the test releases it.
pub(super) struct CommandGate {
    _dir: tempfile::TempDir,
    file: std::fs::File,
    pub(super) command: String,
}
impl CommandGate {
    pub(super) fn new(code: i32) -> Self {
        use std::os::unix::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("release");
        let name = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&path)
            .unwrap();
        let command = format!(
            "read -r line < '{}'; printf 'finished\\n'; exit {code}",
            path.display()
        );
        Self {
            _dir: dir,
            file,
            command,
        }
    }
    pub(super) fn release(&mut self) {
        use std::io::Write;
        self.file.write_all(b"go\n").unwrap();
    }
}
impl Drop for CommandGate {
    fn drop(&mut self) {
        use std::io::Write;
        let _ = self.file.write_all(b"go\n");
    }
}
