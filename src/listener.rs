use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use crate::{Error, Result};

/// Makes a listener thread return.
pub(crate) type Stop = Box<dyn FnOnce() + Send>;

/// Where a listener thread reports that it is listening, or why it could not start.
pub(crate) type Ready = mpsc::Sender<Result<Stop>>;

/// A running listener. It stops when dropped, or when [`Listener::stop`] is called.
///
/// The callback runs on a thread that deskwing owns. After `stop` returns, the callback
/// will not run again.
#[must_use = "the listener stops as soon as it is dropped"]
pub struct Listener {
    stop: Option<Stop>,
    thread: Option<JoinHandle<()>>,
}

impl Listener {
    /// Starts `run` on a new thread and waits until it reports whether it could start.
    ///
    /// `run` receives a sender. It sends `Ok(stop)` once it is listening, where `stop` is a
    /// function that makes it return, or `Err` if it could not start.
    pub(crate) fn spawn<F>(name: &str, run: F) -> Result<Self>
    where
        F: FnOnce(Ready) + Send + 'static,
    {
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || run(ready_tx))
            .map_err(|source| Error::Os {
                context: "start the listener thread",
                source,
            })?;

        match ready_rx.recv() {
            Ok(Ok(stop)) => Ok(Self {
                stop: Some(stop),
                thread: Some(thread),
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(_) => {
                let _ = thread.join();
                Err(Error::Other(
                    "the listener thread ended before it started listening".into(),
                ))
            }
        }
    }

    /// Stops listening and waits for the listener thread to end.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop();
        }
        if let Some(thread) = self.thread.take() {
            // The callback may drop the listener from its own thread; it cannot join itself.
            if thread.thread().id() != thread::current().id() {
                let _ = thread.join();
            }
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl std::fmt::Debug for Listener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Listener")
            .field("running", &self.thread.is_some())
            .finish()
    }
}
