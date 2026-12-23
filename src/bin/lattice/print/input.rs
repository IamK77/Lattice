//! The task, from the command line, standard input, or both.

use std::io::Read;
use std::sync::mpsc;
use std::time::Duration;

/// Roughly what the largest context window among the shipped profiles holds,
/// a million tokens at four bytes each. More could not be read anyway.
pub(super) const LIMIT: usize = 4 * 1024 * 1024;

/// A program that starts another one often leaves its input open without ever
/// closing it. Skipping it after a while would silently lose a slow input, so
/// this only says what is being waited for.
const PATIENCE: Duration = Duration::from_secs(3);

/// Everything `from` has, until it ends.
pub(super) fn read(
    from: impl Read + Send + 'static,
    still_waiting: impl FnOnce(),
) -> Result<String, String> {
    let (send, received) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = from.take(LIMIT as u64 + 1).read_to_end(&mut bytes);
        let _ = send.send(read.map(|_| bytes));
    });
    let bytes = match received.recv_timeout(PATIENCE) {
        Err(mpsc::RecvTimeoutError::Timeout) => {
            still_waiting();
            received.recv()
        }
        answer => answer.map_err(|_| mpsc::RecvError),
    };
    let bytes = bytes
        .map_err(|_| "reading standard input failed".to_string())?
        .map_err(|error| format!("cannot read standard input: {error}"))?;
    if bytes.len() > LIMIT {
        return Err(format!(
            "standard input has more than {} MiB. Put it in a file and name the file in the task",
            LIMIT / 1024 / 1024
        ));
    }
    String::from_utf8(bytes).map_err(|_| "standard input is not valid UTF-8".to_string())
}

/// What the model is told. `piped` is `None` when standard input is a terminal.
pub(super) fn task(argument: Option<String>, piped: Option<String>) -> Result<String, String> {
    let said = |text: &String| !text.trim().is_empty();
    match (argument, piped.filter(said)) {
        (Some(task), _) if !said(&task) => Err("the task is empty".into()),
        (Some(task), None) => Ok(task),
        (Some(task), Some(piped)) => {
            let piped = piped.trim_end_matches('\n');
            Ok(format!("{task}\n\n<stdin>\n{piped}\n</stdin>"))
        }
        (None, Some(piped)) => Ok(piped),
        (None, None) => Err(
            "there is no task. Write it after -p, in quotes, or pipe it to standard input".into(),
        ),
    }
}

#[cfg(test)]
#[path = "input/tests.rs"]
mod tests;
