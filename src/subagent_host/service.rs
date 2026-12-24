//! The host on a thread of its own, for a conversation that has one kernel.
//!
//! The thread of the conversation is busy for as long as a command or the model
//! runs, and opening a stream takes a while. With the two apart, an expert
//! starts when it is sent, and the conversation does not wait for that.

use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::thread::JoinHandle;

use super::desk::Desk;
use super::*;

/// The conversation's side of it.
pub struct Service {
    desk: Desk,
    bell: Sender<Ring>,
    thread: Option<JoinHandle<()>>,
}

impl Service {
    /// `host` and `streams` are built on the new thread, which keeps them.
    pub fn start(
        kernel: &mut Kernel,
        host: impl FnOnce() -> SubagentHost + Send + 'static,
        streams: impl FnOnce() -> StreamHost + Send + 'static,
    ) -> Self {
        let (bell, rings) = channel();
        // Only the kernel knows the stream it actually opened.
        let parent = kernel.log().stream().to_string();
        let back = kernel.injector(SUBAGENT_INSTANCE);
        let port = format!("{SUBAGENT_INSTANCE}.{}", subagent::PERMISSION_PORT);
        let gate = gate_of(kernel, &port);
        let reader = Some(kernel.log().reader());
        let desk = Desk::new(&parent, back, reader, gate, Some(bell.clone()));
        desk.runs_with(crate::session::present_model(kernel));
        let mut follower = desk.follower(SUBAGENT_INSTANCE);
        kernel.subscribe_log(move |event| follower.observe(event));
        let served = desk.clone();
        let thread = std::thread::spawn(move || {
            // However this thread ends, nobody is left waiting for it.
            let _closing = Closing(served.clone());
            let mut host = host();
            served.post().hold_for(host.limits.together);
            host.desks.insert(parent.clone(), served.clone());
            let mut view = Apart {
                parent,
                children: streams(),
            };
            loop {
                host.start(&mut view);
                let rung = match served.post().flush_due() {
                    Some(left) => rings.recv_timeout(left),
                    None => rings.recv().map_err(|_| RecvTimeoutError::Disconnected),
                };
                match rung {
                    Ok(Ring::Look) | Err(RecvTimeoutError::Timeout) => {}
                    Ok(Ring::Close) | Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        });
        Self {
            desk,
            bell,
            thread: Some(thread),
        }
    }

    /// After the conversation may have got another model.
    pub fn runs_with(&self, kernel: &Kernel) {
        self.desk.runs_with(crate::session::present_model(kernel));
    }

    /// Tell all experts to stop. Their reports come until it is dropped.
    pub fn request_shutdown(&self) {
        self.desk.shut_down();
        let _ = self.bell.send(Ring::Close);
    }
}

/// Waits until every expert has stopped, whatever made the conversation end.
impl Drop for Service {
    fn drop(&mut self) {
        self.request_shutdown();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Closing(Desk);
impl Drop for Closing {
    fn drop(&mut self) {
        self.0.close(HOST_FAILED);
    }
}

/// Opens streams, and has nothing to do with the conversation's kernel.
struct Apart {
    parent: String,
    children: StreamHost,
}

impl Apart {
    /// A child id colliding with the conversation would take it over.
    fn check(&self, stream: &str) -> Result<(), String> {
        match stream == self.parent {
            true => Err(format!("{stream} is the conversation itself")),
            false => Ok(()),
        }
    }
}

impl Streams for Apart {
    fn open_streams(&self) -> Vec<String> {
        Vec::new()
    }

    fn requests_from(&self, _: &str, _: u64) -> Result<RequestBatch, String> {
        Ok(RequestBatch::default())
    }

    fn open_detached(&mut self, stream: &str, template: &str) -> Result<Kernel, String> {
        self.check(stream)?;
        self.children.open_detached(stream, template)
    }

    fn open_captured(&mut self, stream: &str, snapshot: &Value) -> Result<Kernel, String> {
        self.check(stream)?;
        self.children.open_captured(stream, snapshot)
    }

    fn open_made(&mut self, stream: &str, template: StreamTemplate) -> Result<Kernel, String> {
        self.check(stream)?;
        self.children.open_made(stream, template)
    }

    fn ledger_of(&self, stream: &str) -> Option<String> {
        self.children.ledger_of(stream)
    }

    fn injector_for(&self, stream: &str, instance: &str) -> Option<Injector> {
        self.children.injector_for(stream, instance)
    }
}
