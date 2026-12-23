//! Ctrl-C, SIGTERM, a closed terminal. The first signal asks the run to stop,
//! which takes a moment, because commands and components are wound down. A later
//! one ends the process at once, with what is left of them still running.

/// The signal that asked this run to stop, if any.
pub(super) fn received() -> Option<i32> {
    imp::received()
}

/// Take the signals over from the system, which would end the process at once.
pub(super) fn listen() {
    imp::listen()
}

#[cfg(unix)]
mod imp {
    use std::sync::atomic::{AtomicI32, AtomicI64, Ordering};

    static RECEIVED: AtomicI32 = AtomicI32::new(0);
    /// When the first one came, in milliseconds
    static SINCE: AtomicI64 = AtomicI64::new(0);

    /// Within this time a further signal is the same request. `timeout` sends
    /// one to its command and one to the whole group, and a launcher may pass
    /// on a Ctrl-C that the terminal has delivered already.
    const ONE_REQUEST: i64 = 1000;

    pub fn received() -> Option<i32> {
        Some(RECEIVED.load(Ordering::Relaxed)).filter(|signal| *signal != 0)
    }

    /// Only what is allowed in a signal handler: atomics, `clock_gettime`, and
    /// `_exit`.
    extern "C" fn note(signal: libc::c_int) {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) };
        #[allow(clippy::unnecessary_cast)] // the field types differ by platform
        let now = (time.tv_sec as i64 * 1000 + time.tv_nsec as i64 / 1_000_000).max(1);
        match SINCE.compare_exchange(0, now, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => RECEIVED.store(signal, Ordering::Relaxed),
            Err(first) if now - first < ONE_REQUEST => {}
            Err(_) => unsafe { libc::_exit(128 + signal) },
        }
    }

    pub fn listen() {
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT] {
            unsafe {
                let mut before: libc::sigaction = std::mem::zeroed();
                libc::sigaction(signal, std::ptr::null(), &mut before);
                // Whoever started this wants it ignored: `nohup`, or a shell
                // for `lattice … &`, where Ctrl-C is meant for what is in front
                if before.sa_sigaction == libc::SIG_IGN {
                    continue;
                }
                let mut action: libc::sigaction = std::mem::zeroed();
                action.sa_sigaction = note as *const () as libc::sighandler_t;
                action.sa_flags = libc::SA_RESTART;
                libc::sigemptyset(&mut action.sa_mask);
                libc::sigaction(signal, &action, std::ptr::null_mut());
            }
        }
    }
}

#[cfg(not(unix))]
mod imp {
    pub fn received() -> Option<i32> {
        None
    }
    pub fn listen() {}
}
