//! Which of the two protocols a server speaks.
//!
//! The specification of 2026-07-28 says how to find out: ask `server/discover`,
//! which only the later protocol has. An answer, or an error that only the later
//! protocol has, settles it. After anything else the server gets the greeting
//! of the earlier one.
//!
//! No answer needs more care, because what is recorded here lasts. A server can
//! be silent because it does not know the question, and it can still be loading
//! its package. So silence counts only from a server that has just shown how
//! long it takes to start.

use std::time::{Duration, Instant};

use rmcp::model::ProtocolVersion;
use tokio_util::sync::CancellationToken;

use super::{CallFailure, Connection, Endpoint, Era, Limits, Sign};

/// For the first question. It is what the SDK gives a server too, and no loss if
/// it is too short: the question is then asked again.
const FIRST: Duration = Duration::from_secs(10);

/// The errors that the later protocol defines, and keeps for later ones of its
/// own. The earlier one had a single one among them.
pub(super) fn is_later_error(code: i32) -> bool {
    const URL_ELICITATION_REQUIRED: i32 = -32042;
    (-32099..=-32020).contains(&code) && code != URL_ELICITATION_REQUIRED
}

pub(super) fn has_a_greeting(version: &ProtocolVersion) -> bool {
    version.as_str() < ProtocolVersion::V_2026_07_28.as_str()
}

/// Starts the server up to three times, each time as `server` says. An
/// error means that it cannot be used at all.
pub(crate) fn find_era(
    server: impl Fn() -> Endpoint,
    limits: Limits,
    cancel: &CancellationToken,
) -> Result<Era, CallFailure> {
    let attempt = |era, start: Duration| {
        let limits = Limits { start, ..limits };
        Connection::attempt(server(), era, limits, cancel).map(drop)
    };
    let discover = |time| attempt(Era::Stateless, time);
    let greet = || attempt(Era::Greeting, limits.start);

    let Err(first) = discover(FIRST.min(limits.start)) else {
        return Ok(Era::Stateless);
    };
    match first.sign {
        Sign::Refused => {
            return greet()
                .map(|()| Era::Greeting)
                .map_err(|not| match not.sign {
                    // It is a later one after all, and had a reason of its own
                    Sign::Stateless => first.failure,
                    _ => not.failure,
                });
        }
        Sign::Silent => {}
        Sign::Stateless | Sign::Unasked => return Err(first.failure),
    }

    let since = Instant::now();
    let greeted = greet();
    let time = match &greeted {
        // About how long it takes to start, now that it has all it needs
        Ok(()) => limits.start.min(FIRST + 2 * since.elapsed()),
        Err(_) => limits.start,
    };
    if let Err(not) = &greeted {
        if not.sign != Sign::Refused {
            return greeted.map(|()| Era::Greeting).map_err(|not| not.failure);
        }
    }
    let Err(second) = discover(time) else {
        return Ok(Era::Stateless);
    };
    match second.sign {
        Sign::Stateless | Sign::Unasked => Err(second.failure),
        Sign::Refused | Sign::Silent => greeted.map(|()| Era::Greeting).map_err(|not| not.failure),
    }
}
