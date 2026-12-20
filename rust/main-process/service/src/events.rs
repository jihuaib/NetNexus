//! Assign one sequence per protocol before fan-out. Each snapshot shares its
//! protocol cursor with all windows.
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
    Grpc {
        name: &'static str,
        data: Arc<Value>,
    },
    Yang {
        name: Arc<str>,
        data: Arc<Value>,
    },
    Syslog {
        seq: u64,
        data: Arc<Value>,
    },
    Service {
        name: &'static str,
        seq: u64,
        data: Arc<Value>,
    },
    Transfer {
        name: &'static str,
        seq: u64,
        data: Arc<Value>,
    },
    Routing {
        name: Arc<str>,
        data: Arc<Value>,
    },
    Resync,
}

pub type Subscription = broadcast::Receiver<Event>;

pub(super) struct Events {
    seq: Arc<AtomicU64>,
    tx: broadcast::Sender<Event>,
}

impl Events {
    pub fn start(rx: broadcast::Receiver<Value>, stop: watch::Receiver<bool>) -> Arc<Self> {
        let (tx, _) = broadcast::channel(netnexus_contracts::process::EVENT_CAPACITY);
        let events = Arc::new(Self {
            seq: Arc::default(),
            tx,
        });
        // Only hold the event channel, never a reference back to the runtime or its directory lock.
        events.forward(rx, stop, events.seq.clone(), |seq, data| Event::Syslog {
            seq,
            data,
        });
        events
    }

    // Routing events invalidate projections. They must not advance the Syslog cursor.
    pub(super) fn routing(&self, name: &str, data: Value) {
        let _ = self.tx.send(Event::Routing {
            name: name.into(),
            data: Arc::new(data),
        });
    }

    pub(super) fn grpc(&self, name: &'static str, data: Value) {
        let _ = self.tx.send(Event::Grpc {
            name,
            data: Arc::new(data),
        });
    }

    pub(super) fn yang(&self, name: &str, data: Value) {
        let _ = self.tx.send(Event::Yang {
            name: name.into(),
            data: Arc::new(data),
        });
    }
    pub fn resync(&self) {
        let _ = self.tx.send(Event::Resync);
    }

    pub fn syslog(&self, data: Value) {
        let _ = self.tx.send(Event::Syslog {
            seq: self.seq.fetch_add(1, Ordering::AcqRel) + 1,
            data: Arc::new(data),
        });
    }

    pub(super) fn publish_service(&self, name: &'static str, seq: &AtomicU64, data: Value) {
        let _ = self.tx.send(Event::Service {
            name,
            seq: seq.fetch_add(1, Ordering::AcqRel) + 1,
            data: Arc::new(data),
        });
    }

    pub(super) fn service(
        &self,
        name: &'static str,
        rx: broadcast::Receiver<Value>,
        stop: watch::Receiver<bool>,
        seq: Arc<AtomicU64>,
    ) {
        self.forward(rx, stop, seq, move |seq, data| Event::Service {
            name,
            seq,
            data,
        });
    }

    pub fn publish_transfer(&self, name: &'static str, cursor: &AtomicU64, data: Value) {
        let _ = self.tx.send(Event::Transfer {
            name,
            seq: cursor.fetch_add(1, Ordering::AcqRel) + 1,
            data: Arc::new(data),
        });
    }

    pub fn sequence(&self) -> u64 {
        self.seq.load(Ordering::Acquire)
    }

    pub fn subscribe(&self) -> Subscription {
        self.tx.subscribe()
    }

    pub(super) fn transfer(
        &self,
        name: &'static str,
        rx: broadcast::Receiver<Value>,
        stop: watch::Receiver<bool>,
    ) -> Arc<AtomicU64> {
        let seq = Arc::new(AtomicU64::new(0));
        self.forward(rx, stop, seq.clone(), move |seq, data| Event::Transfer {
            name,
            seq,
            data,
        });
        seq
    }

    fn forward(
        &self,
        mut rx: broadcast::Receiver<Value>,
        mut stop: watch::Receiver<bool>,
        seq: Arc<AtomicU64>,
        envelope: impl Fn(u64, Arc<Value>) -> Event + Send + 'static,
    ) {
        let tx = self.tx.clone();
        tokio::spawn(async move {
            while !*stop.borrow() {
                let received = tokio::select! {
                    _ = stop.changed() => break,
                    result = rx.recv() => result,
                };
                let event = match received {
                    Ok(data) => envelope(seq.fetch_add(1, Ordering::AcqRel) + 1, Arc::new(data)),
                    Err(RecvError::Closed) => break,
                    Err(RecvError::Lagged(_)) => {
                        seq.fetch_add(1, Ordering::AcqRel);
                        rx = rx.resubscribe();
                        Event::Resync
                    }
                };
                let _ = tx.send(event);
            }
        });
    }
}
