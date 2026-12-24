//! A signal that ends the process ends it at once, as ever, but not before the
//! terminal is given back. The interface is not asked to do that: it may be
//! stuck, or wait for keys of a terminal that is gone.
use super::super::backdrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

/// What the handler needs, made while there is still time.
struct Before {
    terminal: i32,
    modes: libc::termios,
    /// Switches off what Lattice has switched on
    rest: Vec<u8>,
}

static BEFORE: OnceLock<Before> = OnceLock::new();
static HELD: AtomicBool = AtomicBool::new(false);
static ENDING: AtomicBool = AtomicBool::new(false);

/// Call this before anything in the terminal is changed. `rest` is written to
/// it, whether all of that change has been made by then or not.
pub(super) fn hold(rest: Vec<u8>) {
    let read = |terminal: i32| {
        let mut modes = unsafe { std::mem::zeroed() };
        let read = unsafe { libc::tcgetattr(terminal, &mut modes) };
        (read == 0).then_some((terminal, modes))
    };
    // The output can go through a pipe that ends in the terminal after all
    let Some((terminal, modes)) = read(libc::STDOUT_FILENO).or_else(|| read(libc::STDIN_FILENO))
    else {
        return;
    };
    // One process has the terminal once
    let _ = BEFORE.set(Before {
        terminal,
        modes,
        rest,
    });
    HELD.store(true, Ordering::Release);
    let signals = [libc::SIGTERM, libc::SIGHUP, libc::SIGINT, libc::SIGQUIT];
    crate::signals::handle(&signals, end, 0);
}

/// The terminal has been given back.
pub(super) fn release() {
    HELD.store(false, Ordering::Release);
}

/// Only what is allowed in a signal handler: atomics, `poll`, `write`,
/// `tcgetpgrp`, `getpgrp`, `tcsetattr`, `signal`, and `raise`.
extern "C" fn end(signal: i32) {
    // Launchers pass a signal on that has already arrived. A second one must
    // not end the process while another thread is still at work here.
    if ENDING.swap(true, Ordering::AcqRel) {
        return;
    }
    if HELD.swap(false, Ordering::AcqRel) {
        if let Some(before) = BEFORE.get() {
            give_back(before);
        }
    }
    // The system has its own way with the signal again. It is held back until
    // this function returns.
    unsafe {
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
}

fn give_back(before: &Before) {
    if backdrop::cursor_is_set() {
        write(before.terminal, backdrop::RESET_CURSOR.as_bytes());
    }
    write(before.terminal, &before.rest);
    // In the background the terminal has the modes of somebody else. It is -1
    // for a terminal that no group of processes belongs to.
    let front = unsafe { libc::tcgetpgrp(before.terminal) };
    if front == -1 || front == unsafe { libc::getpgrp() } {
        unsafe { libc::tcsetattr(before.terminal, libc::TCSANOW, &before.modes) };
    }
}

/// How long a terminal may be busy with what it was sent before. One that takes
/// nothing at all must not keep the process.
const PATIENCE_MS: i32 = 200;

fn write(terminal: i32, bytes: &[u8]) {
    let mut ready = libc::pollfd {
        fd: terminal,
        events: libc::POLLOUT,
        revents: 0,
    };
    // macOS cannot wait for `/dev/tty` and says that it is not open
    let possible = libc::POLLOUT | libc::POLLNVAL;
    unsafe {
        if libc::poll(&mut ready, 1, PATIENCE_MS) == 1 && ready.revents & possible != 0 {
            libc::write(terminal, bytes.as_ptr().cast(), bytes.len());
        }
    }
}
