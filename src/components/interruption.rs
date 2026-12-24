//! Whether an interrupt covers a call, for the components a call can still
//! reach after the person said stop.

use std::collections::HashSet;
use std::io;

use serde_json::json;

use crate::{core_events as ce, Ctx, EventEnvelope, LogReader};

/// Who stopped a component at work on a call: its own deadline, or the person.
/// `delivered` are the events it was handed for that call.
pub(super) fn stopped_by(ctx: &Ctx, delivered: &[&str]) -> io::Result<&'static str> {
    let now = ctx.log().snapshot_end();
    for id in delivered {
        if ctx.log().overdue(ctx.source(), id, now)? {
            return Ok("deadline");
        }
    }
    Ok("user")
}

/// The end of a call that was stopped before anything was done for it.
pub(super) fn not_run(by: &str, request: &EventEnvelope) -> serde_json::Value {
    let details = json!({"mayHaveRun": false});
    json!({"by": by, "call": request.payload["call"], "details": details})
}

/// Whether this `core.control.interrupted` is the person stopping everything,
/// and not the outcome of one call.
pub(crate) fn is_stop(event: &EventEnvelope) -> bool {
    event.payload["by"] == "user" && event.payload.get("call").is_none()
}

/// Whether the person interrupted after `request` was first made.
///
/// Gates can forward an old request after the stop has been delivered, so the
/// moment that counts is the one of the earliest copy. Only copies of this very
/// call are followed, not unrelated historical work.
pub(crate) fn covers(log: &LogReader, request: &EventEnvelope) -> io::Result<bool> {
    let mut since = request.seq;
    let mut pending = request.causes.clone();
    let mut seen = HashSet::new();
    while let Some(id) = pending.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        let parent = log.get(&id)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Missing operation ancestor: {id}"),
            )
        })?;
        if parent.event_type == ce::TOOL_EXEC_STARTED
            && parent.payload["call"] == request.payload["call"]
            && parent.payload["tool"] == request.payload["tool"]
        {
            since = since.min(parent.seq);
            pending.extend(parent.causes);
        }
    }
    let mut stops = Vec::new();
    log.scan_back_headers(|header, _| {
        if header.seq <= since {
            return Ok(Some(()));
        }
        if header.event_type == ce::INTERRUPTED {
            stops.push(header.id.clone());
        }
        Ok(None)
    })?;
    for id in stops {
        if log.get(&id)?.is_some_and(|event| is_stop(&event)) {
            return Ok(true);
        }
    }
    Ok(false)
}
