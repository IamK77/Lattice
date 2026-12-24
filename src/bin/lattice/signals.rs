//! Taking signals over from the system, for those who have something to do
//! before the process ends.

/// `handler` may only do what is allowed in one. A signal that is ignored stays
/// so, because whoever started this wants that: `nohup`, or a shell for
/// `lattice … &`, where Ctrl-C is meant for what is in front.
#[cfg(unix)]
pub(crate) fn handle(signals: &[i32], handler: extern "C" fn(i32), flags: i32) {
    for signal in signals {
        unsafe {
            let mut before: libc::sigaction = std::mem::zeroed();
            libc::sigaction(*signal, std::ptr::null(), &mut before);
            if before.sa_sigaction == libc::SIG_IGN {
                continue;
            }
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = handler as *const () as libc::sighandler_t;
            action.sa_flags = flags;
            // One at a time, whichever thread they come in on
            libc::sigfillset(&mut action.sa_mask);
            libc::sigaction(*signal, &action, std::ptr::null_mut());
        }
    }
}
