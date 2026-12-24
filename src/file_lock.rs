//! The lock that writers of a settings file take on the file beside it.
//!
//! A program that is being started holds a copy of every open file of this
//! process until its own code runs, and so a lock that was already given back.
//! That lasts some milliseconds. A refusal right away would report another
//! writer where there is none.
use std::fs::{File, TryLockError};
use std::time::Duration;

/// How long another writer is waited for. The one who saves is waiting too.
const PATIENCE: Duration = Duration::from_secs(1);
const PAUSE: Duration = Duration::from_millis(10);

/// `busy` is what to say when somebody else still has it after the wait.
pub(crate) fn lock(file: &File, busy: &str) -> Result<(), String> {
    lock_with(file, busy, std::thread::sleep)
}

fn lock_with(file: &File, busy: &str, mut wait: impl FnMut(Duration)) -> Result<(), String> {
    let mut left = PATIENCE;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(()),
            Err(TryLockError::Error(error)) => {
                return Err(format!("cannot lock the settings for writing: {error}"));
            }
            Err(TryLockError::WouldBlock) if left.is_zero() => return Err(busy.to_string()),
            Err(TryLockError::WouldBlock) => {
                let pause = PAUSE.min(left);
                wait(pause);
                left -= pause;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{add_to, load_from};
    use serde_json::json;

    fn open(path: &std::path::Path) -> File {
        File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .unwrap()
    }

    #[test]
    fn a_lock_that_comes_free_during_the_wait_is_taken() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock");
        let mut other = Some(open(&path));
        other.as_ref().unwrap().try_lock().unwrap();
        let mine = open(&path);
        let mut waits = 0;
        lock_with(&mine, "busy", |pause| {
            waits += 1;
            if waits == 3 {
                other = None;
            }
            // A program that a test beside this one starts can still have it
            std::thread::sleep(pause);
        })
        .unwrap();
        assert!(waits >= 3);
        assert!(open(&path).try_lock().is_err());
    }

    #[test]
    fn a_writer_that_keeps_the_lock_is_reported_after_a_bounded_wait() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock");
        let other = open(&path);
        other.try_lock().unwrap();
        let mut waited = Duration::ZERO;
        let refused = lock_with(&open(&path), "busy", |pause| waited += pause);
        assert_eq!(refused, Err("busy".to_string()));
        assert_eq!(waited, PATIENCE);
    }

    /// Without the wait one of the first saves is refused.
    #[cfg(unix)]
    #[test]
    fn settings_are_saved_while_other_programs_are_being_started() {
        use std::os::unix::process::CommandExt;
        use std::sync::atomic::{AtomicBool, Ordering};
        const SAVES: usize = 20;
        let dir = tempfile::tempdir().unwrap();
        let (models, preferences) = (
            dir.path().join("models.json"),
            dir.path().join("preferences.json"),
        );
        let done = AtomicBool::new(false);
        let start_programs = || {
            while !done.load(Ordering::Relaxed) {
                let mut command = std::process::Command::new("true");
                // Commands of the model can be started this way: first as a
                // copy of this process.
                // SAFETY: it does nothing
                unsafe { command.pre_exec(|| Ok(())) };
                command.status().unwrap();
            }
        };
        let save = || -> Result<(), String> {
            for at in 0..SAVES {
                let entry = json!({"adapter": "scripted", "model": "m"});
                add_to(&models, &format!("m{at}"), entry)?;
            }
            for at in 0..SAVES {
                crate::preferences::set_in(&preferences, &format!("p{at}"), json!(at))?;
            }
            Ok(())
        };
        let saved = std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(start_programs);
            }
            let saved = save();
            done.store(true, Ordering::Relaxed);
            saved
        });
        assert_eq!(saved, Ok(()));
        assert_eq!(load_from(&models).0.len(), SAVES);
        let kept = crate::preferences::load_from(&preferences);
        assert_eq!(kept.as_object().unwrap().len(), SAVES);
    }
}
