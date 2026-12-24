use std::collections::HashSet;
use std::fmt;
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::contracts::core_events as ce;
use crate::contracts::event::{EventDraft, EventEnvelope};
use crate::kernel::host::{Injector, Kernel, StopHandle, KERNEL_SOURCE};
use crate::kernel::log::{EventLog, LogReader};

/// Runs one kernel on a thread of its own: whenever something is injected into
/// the stream, or a background task wakes it, the kernel runs until it is quiet.
///
/// A process that keeps many streams open gives each its own driver. They share
/// nothing, so a stream whose ledger can no longer be written ends alone.
///
/// The ledger stays open until [`StreamDriver::stop`] hands it back. Dropping a
/// driver asks its stream to stop, does not wait, and closes the ledger when the
/// stream has wound down.
pub struct StreamDriver {
    injector: Injector,
    stop: StopHandle,
    reader: LogReader,
    shared: Arc<Shared>,
    /// Gives the ledger back, once
    thread: Mutex<Option<JoinHandle<EventLog>>>,
}

/// What a driver tells its subscribers.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum DriverEvent {
    /// An event was recorded.
    Appended(Arc<EventEnvelope>),
    /// Something to show right away that is not recorded, such as a piece of a
    /// reply that is still being written.
    #[non_exhaustive]
    Notice { source: String, payload: Value },
    /// The stream is over. Nothing follows this.
    Ended(DriverEnd),
}

/// A turn that is over.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct TurnEnd {
    pub outcome: TurnOutcome,
    /// `core.control.turn_completed`
    pub event: EventEnvelope,
    /// The `core.output.reply` that belongs to it, if the loop sent one
    pub reply: Option<EventEnvelope>,
}

/// How a turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TurnOutcome {
    /// With an answer, or with a finish tool.
    Completed,
    /// With an answer, although the loop is configured to require a finish tool.
    Unfinished,
    /// The model call was cancelled, by an interrupt.
    Interrupted,
    /// The model answered with an error. The reply's `error` says which.
    Failed,
    /// The model call got no answer: its adapter crashed, is missing, or ran out
    /// of time, or the context gate failed or turned the call away. The turn is
    /// caused by a `core.control.interrupted` event, whose `reason` says why, or
    /// by what an adapter that ran out of time sent when it was told to stop.
    /// Interrupting a compaction ends here as well, because the call it held up
    /// was never made.
    Unanswered,
}

/// Why a stream is over.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DriverEnd {
    /// It was asked to stop.
    Stopped,
    /// Its ledger could not be written. What was recorded before that is intact
    /// and can be read.
    LedgerFailed(String),
    /// The driver's thread panicked, which is a bug.
    Crashed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DriverError {
    /// The stream is over, or stopping, so there is nothing to do this to.
    Ended(DriverEnd),
    /// Nothing happened in the time given. The stream goes on.
    TimedOut,
    /// There is no agent loop to end a turn: it has failed or crashed, or the
    /// assembly has none. The stream is still open, but only starting it again
    /// brings the loop back.
    LoopFailed(String),
    /// The ledger could not be read, so whether the turn ended is unknown.
    Unreadable(String),
}

impl fmt::Display for DriverEnd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stopped => write!(f, "the stream was stopped"),
            Self::LedgerFailed(problem) => write!(f, "{problem}"),
            Self::Crashed => write!(f, "the stream's driver crashed"),
        }
    }
}

impl fmt::Display for DriverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ended(end) => write!(f, "{end}"),
            Self::TimedOut => write!(f, "timed out"),
            Self::LoopFailed(problem) => write!(f, "the agent loop is gone: {problem}"),
            Self::Unreadable(problem) => write!(f, "cannot read the ledger: {problem}"),
        }
    }
}

impl std::error::Error for DriverError {}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    subscribers: Vec<mpsc::Sender<DriverEvent>>,
    /// How many turns ended since the driver took over
    turns: u64,
    /// The instances able to end a turn that are still there
    loops: HashSet<String>,
    /// What happened to the last of them
    loop_failure: Option<String>,
    /// Asked to stop: nothing new is accepted, though the stream may still be
    /// winding down.
    stopping: bool,
    /// Final, and already told to the subscribers
    end: Option<DriverEnd>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Say why the stream is over, to subscribers and to whoever waits. Only the
    /// first reason counts.
    fn end(&self, end: DriverEnd) {
        let mut state = self.lock();
        if state.end.is_none() {
            state.publish(&DriverEvent::Ended(end.clone()));
            state.subscribers.clear();
            state.end = Some(end);
            self.changed.notify_all();
        }
    }
}

impl State {
    fn publish(&mut self, event: &DriverEvent) {
        self.subscribers
            .retain(|subscriber| subscriber.send(event.clone()).is_ok());
    }

    /// Whether this changes anything for those who wait for a turn.
    fn observe(&mut self, event: &EventEnvelope) -> bool {
        if event.event_type == ce::TURN_COMPLETED {
            self.turns += 1;
            return true;
        }
        if event.source != KERNEL_SOURCE {
            return false;
        }
        let (instance, problem) = match event.event_type.as_str() {
            ce::COMPONENT_CRASHED => (&event.payload["component"], &event.payload["detail"]),
            ce::ERROR if event.payload["code"] == "core.component_failed" => (
                &event.payload["detail"]["component"],
                &event.payload["message"],
            ),
            _ => return false,
        };
        let gone = instance
            .as_str()
            .is_some_and(|instance| self.loops.remove(instance));
        if !gone || !self.loops.is_empty() {
            return false;
        }
        self.loop_failure = Some(problem.as_str().unwrap_or_default().to_string());
        true
    }

    /// Whether anything can still be asked of the stream.
    fn check_open(&self) -> Result<(), DriverError> {
        match &self.end {
            Some(end) => Err(DriverError::Ended(end.clone())),
            None if self.stopping => Err(DriverError::Ended(DriverEnd::Stopped)),
            None => Ok(()),
        }
    }
}

/// Lives as long as the driver's thread does, so that everyone hears of the end
/// even if the thread panics.
struct Farewell(Arc<Shared>);

impl Drop for Farewell {
    fn drop(&mut self) {
        self.0.end(DriverEnd::Crashed); // unless another end was announced
    }
}

impl StreamDriver {
    /// Take over a kernel and start running it. The driver uses the kernel's
    /// notice handler, so one set before is replaced.
    ///
    /// # Panics
    ///
    /// If the kernel's wake receiver was already taken: whoever has it is
    /// driving this kernel.
    pub fn spawn(mut kernel: Kernel) -> Self {
        let wakes = kernel
            .take_wake_receiver()
            .expect("a kernel can have only one driver");
        let shared = Arc::new(Shared::default());
        {
            let mut state = shared.lock();
            state.loops = loops(&kernel);
            if state.loops.is_empty() {
                state.loop_failure = Some("no running component can end a turn".into());
            }
        }
        let recorded = Arc::clone(&shared);
        kernel.subscribe_log(move |event| {
            let mut state = recorded.lock();
            if state.observe(event) {
                recorded.changed.notify_all();
            }
            if !state.subscribers.is_empty() {
                state.publish(&DriverEvent::Appended(Arc::new(event.clone())));
            }
        });
        let noticed = Arc::clone(&shared);
        kernel.set_notice_handler(move |source, payload| {
            noticed.lock().publish(&DriverEvent::Notice {
                source: source.to_string(),
                payload: payload.clone(),
            });
        });
        let (injector, stop) = (kernel.injector(""), kernel.stop_handle());
        let reader = kernel.log().reader();
        let running = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("lattice stream".into())
            .spawn(move || {
                let _farewell = Farewell(Arc::clone(&running));
                if let Err(problem) = drive(&mut kernel, &wakes, &running) {
                    // Nothing more can be recorded, so there is nothing to wait
                    // for before saying so. Winding down can take a while.
                    running.end(DriverEnd::LedgerFailed(problem));
                }
                kernel.drain_stopped_inputs();
                let log = kernel.shutdown();
                running.end(match log.write_failure() {
                    Some(error) => {
                        DriverEnd::LedgerFailed(format!("cannot write the ledger: {error}"))
                    }
                    None => DriverEnd::Stopped,
                });
                log
            })
            .expect("cannot start a thread for the stream");
        Self {
            injector,
            stop,
            reader,
            shared,
            thread: Mutex::new(Some(thread)),
        }
    }

    /// Queue an event as `instance`, from its output `port`, and run the stream.
    ///
    /// `Ok` means queued. Like any emission, the event is checked when its turn
    /// comes, and a bad one is recorded as `core.control.error`. An event that
    /// is still queued when the stream stops is recorded, but starts nothing.
    /// It can be lost in two ways: the ledger fails first, or so much is queued
    /// that one run goes over [`KernelOptions::max_dispatch_per_run`], which
    /// drops an event and records `core.dispatch_budget_exceeded`. What is left
    /// in the queue then waits until something wakes the stream again.
    ///
    /// [`KernelOptions::max_dispatch_per_run`]: crate::KernelOptions::max_dispatch_per_run
    pub fn inject(&self, instance: &str, port: &str, draft: EventDraft) -> Result<(), DriverError> {
        // Held until the event is queued, so that a stop comes after it.
        let state = self.shared.lock();
        state.check_open()?;
        self.injector.speaking_as(instance).emit(port, draft);
        Ok(())
    }

    /// Interrupt what the stream is doing, as a person pressing stop would. The
    /// stream stays open.
    ///
    /// A model call in progress is cancelled, and that ends the turn. A tool in
    /// progress is cancelled as well, but then the loop tells the model, and the
    /// turn ends with the model's answer, or goes on if the model calls more
    /// tools. An interrupt that arrives between two calls cancels nothing. So to
    /// cap what a turn may do, interrupt on every call past the cap, not only on
    /// the first. Count the `core.model.call_started` events that reach the model
    /// adapter: with a context gate, those from the gate, not the loop's. Leave
    /// out calls with a `purpose`, which are not the turn's own, such as the
    /// gate's compactions.
    ///
    /// Speaks as `instance`, usually the frontend, from its output `port` for
    /// `core.control.interrupted`. It reaches the components that port is wired
    /// to: in a usual assembly the model adapter, the tools, and the `faults`
    /// port of the context gate, for its compactions.
    pub fn interrupt(&self, instance: &str, port: &str) -> Result<(), DriverError> {
        self.inject(
            instance,
            port,
            EventDraft::new(ce::INTERRUPTED, &[], json!({"by": "user"})),
        )
    }

    /// Everything recorded and every notice from now on, in order, ending with
    /// [`DriverEvent::Ended`].
    ///
    /// To show a stream from its beginning, subscribe first, then read the
    /// history through [`StreamDriver::reader`], and skip the events that come
    /// twice by their `seq`.
    ///
    /// The channel is unbounded. A slow reader loses nothing, and never holds up
    /// the stream; what it has not read stays in memory. Drop the receiver to
    /// unsubscribe.
    pub fn subscribe(&self) -> mpsc::Receiver<DriverEvent> {
        let (sender, receiver) = mpsc::channel();
        let mut state = self.shared.lock();
        match state.end.clone() {
            Some(end) => drop(sender.send(DriverEvent::Ended(end))),
            None => state.subscribers.push(sender),
        }
        receiver
    }

    /// Wait for the first turn that ends after event number `after`, however it
    /// ends: [`TurnEnd::outcome`] tells an answer from an interruption or an
    /// error. Fails at once if the agent loop itself is gone. A turn that is
    /// parked until background work finishes (`loop.waiting`) has not ended.
    ///
    /// Take `after` from [`LogReader::snapshot_end`] before injecting, and a
    /// turn that is over before this call is still found.
    ///
    /// It is the next turn, not necessarily the one your event started: a turn
    /// already running, or a background wake, can end first. To tell, follow the
    /// `causes` of the returned event back to your own.
    ///
    /// This blocks the calling thread, so call it from a blocking task in async
    /// code. A component may call it, and everything else here, on the driver of
    /// ANOTHER stream: a component has its own thread, and its kernel goes on
    /// while it waits. Two rules keep that safe. Do not wait for a stream that
    /// is itself waiting for you, and never wait for your own. And because
    /// cancelling your delivery does not wake this call, wait in short steps and
    /// check [`Ctx::cancelled`](crate::Ctx::cancelled) between them. A long wait
    /// may put a `core.control.error` with code `core.dispatch_stalled` on the
    /// waiting stream's own ledger, unless its component declares a deadline. It
    /// only reports the wait and stops nothing.
    pub fn wait_turn(&self, after: u64, timeout: Duration) -> Result<TurnEnd, DriverError> {
        // No deadline if it is too far away to express.
        let deadline = Instant::now().checked_add(timeout);
        loop {
            // Counted before looking, so a turn that ends while we look is not
            // slept through.
            let seen = self.shared.lock().turns;
            if let Some(event) = self
                .first_turn_after(after)
                .map_err(|error| DriverError::Unreadable(error.to_string()))?
            {
                return self
                    .describe(event)
                    .map_err(|error| DriverError::Unreadable(error.to_string()));
            }
            let mut state = self.shared.lock();
            while state.turns == seen {
                state.check_open()?;
                if let Some(problem) = &state.loop_failure {
                    return Err(DriverError::LoopFailed(problem.clone()));
                }
                let changed = &self.shared.changed;
                state = match deadline {
                    None => changed.wait(state).unwrap_or_else(|e| e.into_inner()),
                    Some(deadline) => {
                        let left = deadline.saturating_duration_since(Instant::now());
                        if left.is_zero() {
                            return Err(DriverError::TimedOut);
                        }
                        let waited = changed.wait_timeout(state, left);
                        waited.unwrap_or_else(|e| e.into_inner()).0
                    }
                };
            }
        }
    }

    fn first_turn_after(&self, after: u64) -> std::io::Result<Option<EventEnvelope>> {
        let last = self.reader.snapshot_end();
        if after >= last {
            return Ok(None);
        }
        // In steps, because the turn is usually near the start of a history that
        // may be long.
        const STEP: usize = 1024;
        for from in (after + 1..=last).step_by(STEP) {
            let mut found = None;
            let through = last.min(from + STEP as u64 - 1);
            self.reader.try_visit_header_range(from, through, |batch| {
                found = found.take().or_else(|| {
                    batch
                        .iter()
                        .find(|header| header.event_type == ce::TURN_COMPLETED)
                        .map(|header| header.id.clone())
                });
                Ok(())
            })?;
            if let Some(id) = found {
                return self.reader.get(&id);
            }
        }
        Ok(None)
    }

    /// The loop sends the reply and the end of the turn together, from the same
    /// causes.
    fn describe(&self, event: EventEnvelope) -> std::io::Result<TurnEnd> {
        let mut from = event.seq;
        for cause in &event.causes {
            from = from.min(self.reader.header(cause)?.map_or(from, |cause| cause.seq));
        }
        let mut found = None;
        self.reader
            .try_visit_header_range(from, event.seq, |batch| {
                for header in batch {
                    if header.event_type == ce::OUTPUT_REPLY
                        && header.source == event.source
                        && header.causes == event.causes
                    {
                        found = Some(header.id.clone());
                    }
                }
                Ok(())
            })?;
        let reply = found.map_or(Ok(None), |id| self.reader.get(&id))?;
        let mut answered = None;
        let mut unanswered = false;
        for cause in &event.causes {
            match self.reader.get(cause)? {
                Some(cause) if cause.event_type == ce::MODEL_CALL_COMPLETED => {
                    answered = cause.payload["status"].as_str().map(str::to_string);
                    if answered.as_deref() == Some("cancelled")
                        && self.reader.ran_out_of_time(&cause)?
                    {
                        answered = None;
                        unanswered = true;
                    }
                }
                Some(cause) if cause.event_type == ce::INTERRUPTED => unanswered = true,
                _ => {}
            }
        }
        let said = reply.as_ref().map_or(&Value::Null, |reply| &reply.payload);
        let outcome = match answered.as_deref() {
            Some("cancelled") => TurnOutcome::Interrupted,
            Some("error") => TurnOutcome::Failed,
            Some(_) if said["finished"] == false => TurnOutcome::Unfinished,
            Some(_) => TurnOutcome::Completed,
            None if unanswered => TurnOutcome::Unanswered,
            // Another loop, with causes of its own: its reply has to tell.
            None if said["cancelled"] == true => TurnOutcome::Interrupted,
            None if !said["error"].is_null() => TurnOutcome::Failed,
            None => TurnOutcome::Completed,
        };
        Ok(TurnEnd {
            outcome,
            event,
            reply,
        })
    }

    /// A read-only handle on this stream's ledger. It outlives the driver.
    pub fn reader(&self) -> LogReader {
        self.reader.clone()
    }

    /// Why the stream is over, once it is: nothing more will be recorded.
    pub fn ended(&self) -> Option<DriverEnd> {
        self.shared.lock().end.clone()
    }

    /// Ask the stream to stop, without waiting. From here on it accepts nothing
    /// new, and whoever waits for a turn is released. Work in progress is
    /// cancelled, and subscribers hear [`DriverEvent::Ended`] once everything
    /// has wound down.
    pub fn request_stop(&self) {
        // First, so that the driver cannot take the wake that comes with the
        // stop, run out of dispatches before reaching it, and go back to sleep.
        self.shared.lock().stopping = true;
        self.shared.changed.notify_all();
        self.stop
            .request("the stream's driver was asked to stop".into(), None);
    }

    /// Stop the stream and wait until it is closed: work in progress is
    /// cancelled and given an ending, components wind down, and the ledger comes
    /// back. Drop it before opening the ledger again.
    ///
    /// A stream that had already ended gives its ledger back just the same, also
    /// if that ledger can no longer be written. Only the first call gets it;
    /// later ones, and a call after a crash, fail with the reason for the end.
    pub fn stop(&self) -> Result<EventLog, DriverError> {
        self.request_stop();
        // Held while joining, so that a second caller also returns only when the
        // stream is closed.
        let mut thread = self.thread.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(Ok(log)) = thread.take().map(JoinHandle::join) {
            return Ok(log);
        }
        let end = self.ended().unwrap_or(DriverEnd::Crashed);
        Err(DriverError::Ended(end))
    }
}

impl Drop for StreamDriver {
    fn drop(&mut self) {
        self.request_stop();
    }
}

/// The running instances that can end a turn.
fn loops(kernel: &Kernel) -> HashSet<String> {
    let running = kernel.live_manifests().iter();
    running
        .filter(|(_, manifest)| {
            let mut declared = manifest.outputs.iter().flat_map(|port| &port.events);
            declared.any(|event| event == ce::TURN_COMPLETED)
        })
        .map(|(instance, _)| instance.clone())
        .collect()
}

/// Run the kernel every time it is woken, until it stops or its ledger fails.
fn drive(kernel: &mut Kernel, wakes: &mpsc::Receiver<()>, shared: &Shared) -> Result<(), String> {
    loop {
        kernel
            .run_until_quiescent()
            .map_err(|error| error.to_string())?;
        if kernel.is_stopping() {
            return Ok(());
        }
        // A run can return with work still queued, when it has used up what one
        // run may dispatch. A stop behind that work must not wait for a wake:
        // its own may be gone.
        if shared.lock().stopping {
            continue;
        }
        // The kernel itself holds a sender, so this only returns with a wake. One
        // run takes in everything queued, however many wakes announced it.
        if wakes.recv().is_err() {
            return Ok(());
        }
        while wakes.try_recv().is_ok() {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_on_the_drivers_thread_is_an_end_like_any_other() {
        let shared = Arc::new(Shared::default());
        let (sender, events) = mpsc::channel();
        shared.lock().subscribers.push(sender);
        let running = Arc::clone(&shared);
        let crashed = std::thread::spawn(move || {
            let _farewell = Farewell(running);
            panic!("a bug");
        });
        assert!(crashed.join().is_err());
        let told: Vec<_> = events.iter().collect();
        assert!(matches!(told[..], [DriverEvent::Ended(DriverEnd::Crashed)]));
        let refused = shared.lock().check_open().unwrap_err();
        assert_eq!(refused, DriverError::Ended(DriverEnd::Crashed));
    }
}
