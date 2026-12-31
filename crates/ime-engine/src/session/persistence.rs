use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};

type Write = Box<dyn FnOnce() + Send>;

/// One FIFO writer per engine. Bound outstanding private context in memory.
/// If the disk falls behind, apply backpressure rather than losing learning data.
pub(super) struct Persistence {
    sender: Option<SyncSender<Write>>,
    worker: Option<JoinHandle<()>>,
}

impl Persistence {
    pub(super) fn new() -> Self {
        let (sender, receiver) = mpsc::sync_channel::<Write>(128);
        let worker = thread::Builder::new()
            .name("ime-persistence".into())
            .spawn(move || {
                for write in receiver {
                    write();
                }
            })
            .ok();
        Self {
            sender: Some(sender),
            worker,
        }
    }

    pub(super) fn submit(&self, write: impl FnOnce() + Send + 'static) {
        // A failed thread spawn or disconnected worker leaves a synchronous fallback.
        if let Err(mpsc::SendError(write)) = self.sender.as_ref().unwrap().send(Box::new(write)) {
            write();
        }
    }

    #[cfg(test)]
    pub(super) fn flush(&self) {
        let (tx, rx) = mpsc::channel();
        self.submit(move || tx.send(()).unwrap());
        rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    }
}

impl Drop for Persistence {
    fn drop(&mut self) {
        drop(self.sender.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
