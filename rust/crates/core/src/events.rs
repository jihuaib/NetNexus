//! Assign a single sequence before fan-out so snapshots and all windows share one cursor.
use serde_json::Value;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use tokio::sync::{
    broadcast::{self, error::RecvError},
    watch,
};

#[derive(Clone)]
pub enum Event {
    Syslog { seq: u64, data: Arc<Value> },
    Routing { name: Arc<str>, data: Arc<Value> },
    Resync,
}

pub type Subscription = broadcast::Receiver<Event>;

pub(crate) struct Events {
    seq: AtomicU64,
    tx: broadcast::Sender<Event>,
}

impl Events {
    pub fn start(rx: broadcast::Receiver<Value>, stop: watch::Receiver<bool>) -> Arc<Self> {
        let (tx, _) = broadcast::channel(256);
        let events = Arc::new(Self {
            seq: AtomicU64::new(0),
            tx,
        });
        // Only hold the event channel, never a reference back to the runtime or its directory lock.
        tokio::spawn(events.clone().publish(rx, stop));
        events
    }

    // Routing events invalidate projections. They must not advance the Syslog cursor.
    pub(crate) fn routing(&self, name: &str, data: Value) {
        let _ = self.tx.send(Event::Routing {
            name: name.into(),
            data: Arc::new(data),
        });
    }

    pub fn sequence(&self) -> u64 {
        self.seq.load(Ordering::Acquire)
    }

    pub fn subscribe(&self) -> Subscription {
        self.tx.subscribe()
    }

    async fn publish(
        self: Arc<Self>,
        mut rx: broadcast::Receiver<Value>,
        mut stop: watch::Receiver<bool>,
    ) {
        while !*stop.borrow() {
            let received = tokio::select! {
                _ = stop.changed() => break,
                result = rx.recv() => result,
            };
            let event = match received {
                Ok(data) => Event::Syslog {
                    seq: self.seq.fetch_add(1, Ordering::AcqRel) + 1,
                    data: Arc::new(data),
                },
                Err(RecvError::Closed) => break,
                Err(RecvError::Lagged(_)) => {
                    self.seq.fetch_add(1, Ordering::AcqRel);
                    rx = rx.resubscribe();
                    Event::Resync
                }
            };
            let _ = self.tx.send(event);
        }
    }
}
