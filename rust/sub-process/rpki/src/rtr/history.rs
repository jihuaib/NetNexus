use crate::store::model::{Aspa, Delta, Record};
use std::{collections::VecDeque, sync::Arc};

// Single mutations each contribute one serial and one delta. Import, batch
// changes and clear operations never enqueue the bulk data.
pub(super) const HISTORY_ENTRIES: usize = 1024;
const HISTORY_BYTES: usize = 16 * 1024 * 1024;
const SERIAL_HALF_RANGE: u32 = 1 << (u32::BITS - 1);

pub(super) fn newer(candidate: u32, previous: u32) -> bool {
    (1..SERIAL_HALF_RANGE).contains(&candidate.wrapping_sub(previous))
}

fn aspa_bytes(aspa: &Aspa) -> usize {
    aspa.provider_asns.capacity() * size_of::<u32>()
}

fn retained_bytes(delta: &Delta) -> usize {
    size_of::<Delta>()
        + match delta {
            Delta::Replace(old, new) => aspa_bytes(old) + aspa_bytes(new),
            Delta::Announce(record) | Delta::Withdraw(record) => match record {
                Record::Roa(_) => 0,
                Record::RouterKey(key) => key.spki.capacity(),
                Record::Aspa(aspa) => aspa_bytes(aspa),
            },
        }
}

pub(super) struct History {
    pub serial: u32,
    entries: VecDeque<Arc<Delta>>,
    bytes: usize,
}

impl History {
    pub fn new(serial: u32) -> Self {
        Self {
            serial,
            entries: VecDeque::new(),
            bytes: 0,
        }
    }

    /// Preserve a contiguous suffix of committed serials ending at self.serial.
    /// A discontinuity establishes a Cache Reset boundary.
    pub fn publish(&mut self, serial: u32, delta: Option<Delta>) -> bool {
        if serial == self.serial {
            return false;
        }
        let expected = self.serial.wrapping_add(1);
        if newer(serial, self.serial) {
            self.serial = serial;
        }
        let Some(delta) =
            delta.filter(|d| serial == expected && retained_bytes(d) <= HISTORY_BYTES)
        else {
            self.entries.clear();
            self.bytes = 0;
            return true;
        };
        self.bytes += retained_bytes(&delta);
        self.entries.push_back(Arc::new(delta));
        while self.entries.len() > HISTORY_ENTRIES || self.bytes > HISTORY_BYTES {
            if let Some(removed) = self.entries.pop_front() {
                self.bytes -= retained_bytes(&removed);
            }
        }
        false
    }

    /// Cloning handles keeps socket backpressure outside the history lock.
    pub fn since(&self, requested: u32) -> Option<(u32, Vec<Arc<Delta>>)> {
        let count = self.serial.wrapping_sub(requested) as usize;
        let start = self.entries.len().checked_sub(count)?;
        Some((self.serial, self.entries.range(start..).cloned().collect()))
    }
}
