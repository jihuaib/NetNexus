//! Per-family reservations and active bindings. The address pool itself is
//! never materialized, even for large IPv6 prefixes.
use chrono::{DateTime, Local, TimeDelta};
use netnexus_wire::network::{ipv4, ipv6};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashMap},
    net::{Ipv4Addr, Ipv6Addr},
    ops::RangeInclusive,
    time::{Duration, Instant},
};
use tokio::sync::broadcast;

const LEASE_EVENT: u8 = 1;
const OFFER_TIMEOUT: Duration = Duration::from_secs(30);
// Even with maximum-length client identifiers and hostnames, the combined
// snapshot must fit the private transport's 32 MiB JSON response limit.
const MAX_BINDINGS_PER_FAMILY: usize = 16_384;
const LOCAL_TIME: &str = "%Y/%-m/%-d %H:%M:%S";

pub(crate) trait Address: Copy + Ord + Serialize {
    const VERSION: u8;
    const IDENTIFIER: &'static str;
    fn successor(self) -> Option<Self>;
}

impl Address for Ipv4Addr {
    const VERSION: u8 = ipv4::VERSION;
    const IDENTIFIER: &'static str = "macAddr";
    fn successor(self) -> Option<Self> {
        self.to_bits().checked_add(1).map(Self::from_bits)
    }
}

impl Address for Ipv6Addr {
    const VERSION: u8 = ipv6::VERSION;
    const IDENTIFIER: &'static str = "duid";
    fn successor(self) -> Option<Self> {
        self.to_bits().checked_add(1).map(Self::from_bits)
    }
}

pub(crate) enum Details {
    V4 { hostname: String },
    V6 { iaid: String, preferred: u32 },
}

struct Binding<A> {
    ip: A,
    started: DateTime<Local>,
    deadline: Instant,
    // An OFFER / ADVERTISE reserves an address, but does not create a visible lease.
    details: Option<Details>,
}

impl<A: Address> Binding<A> {
    fn info(&self, id: &str, life: u32) -> Option<Value> {
        let mut value = match self.details.as_ref()? {
            Details::V4 { hostname } => json!({"hostname":hostname,"leaseTime":life}),
            Details::V6 { iaid, preferred } => json!({
                "iaid":iaid,"preferredLifetime":preferred,"validLifetime":life
            }),
        };
        let end = self.started + TimeDelta::seconds(life.into());
        value[A::IDENTIFIER] = json!(id);
        value["ip"] = json!(self.ip);
        value["startTime"] = json!(self.started.format(LOCAL_TIME).to_string());
        value["expiresAt"] = json!(end.format(LOCAL_TIME).to_string());
        value["status"] = json!("active");
        Some(value)
    }
}

pub(crate) struct Pool<A> {
    range: RangeInclusive<A>,
    next_free: Option<A>,
    life: u32,
    occupied: BTreeSet<A>,
    clients: HashMap<String, Binding<A>>,
    deadlines: BTreeSet<(Instant, String)>,
    events: broadcast::Sender<Value>,
}

impl<A: Address> Pool<A> {
    pub fn new(start: A, end: A, life: u32, events: &broadcast::Sender<Value>) -> Self {
        Self {
            range: start..=end,
            next_free: Some(start),
            life,
            occupied: BTreeSet::new(),
            clients: HashMap::new(),
            deadlines: BTreeSet::new(),
            events: events.clone(),
        }
    }

    pub fn contains(&self, ip: A) -> bool {
        self.range.contains(&ip)
    }

    fn notify(&self, action: &str, data: Value) {
        let _ = self.events.send(json!({
            "type":LEASE_EVENT, "version":A::VERSION, "opType":action, "data":data
        }));
    }

    pub fn list(&mut self, result: &mut Vec<Value>) {
        self.expire();
        let mut active: Vec<_> = self
            .clients
            .iter()
            .filter(|(_, b)| b.details.is_some())
            .collect();
        active.sort_by_key(|(_, b)| b.started);
        for (id, lease) in active {
            if let Some(mut info) = lease.info(id, self.life) {
                info["id"] = json!(id);
                info["version"] = json!(A::VERSION);
                result.push(info);
            }
        }
    }

    fn remove(&mut self, id: &str) -> Option<Binding<A>> {
        let lease = self.clients.remove(id)?;
        self.occupied.remove(&lease.ip);
        self.deadlines.remove(&(lease.deadline, id.to_owned()));
        if self.next_free.is_none_or(|ip| lease.ip < ip) {
            self.next_free = Some(lease.ip);
        }
        Some(lease)
    }

    pub fn release(&mut self, id: &str) -> bool {
        if let Some(lease) = self.remove(id).filter(|b| b.details.is_some()) {
            self.notify("remove", json!({(A::IDENTIFIER):id, "ip":lease.ip}));
            return true;
        }
        false
    }

    pub fn withdraw_offer(&mut self, id: &str) {
        if self.clients.get(id).is_some_and(|b| b.details.is_none()) {
            self.remove(id);
        }
    }

    pub fn expire(&mut self) {
        let now = Instant::now();
        while let Some((deadline, id)) = self.deadlines.first() {
            if *deadline > now {
                break;
            }
            self.release(&id.clone());
        }
    }

    pub fn offer(&mut self, id: &str) -> Option<A> {
        self.expire();
        if let Some(lease) = self.clients.get(id) {
            return Some(lease.ip);
        }
        self.assign(id, self.next_free?, None)
    }

    pub fn commit(&mut self, id: &str, requested: Option<A>, details: Details) -> Option<A> {
        self.expire();
        let ip = requested
            .or_else(|| self.clients.get(id).map(|b| b.ip))
            .or(self.next_free)?;
        self.assign(id, ip, Some(details))
    }

    fn assign(&mut self, id: &str, ip: A, details: Option<Details>) -> Option<A> {
        let current = self.clients.get(id);
        if !self.contains(ip)
            || (current.is_none() && self.clients.len() >= MAX_BINDINGS_PER_FAMILY)
            || (self.occupied.contains(&ip) && current.is_none_or(|b| b.ip != ip))
        {
            return None;
        }
        let renewal = self.remove(id).is_some_and(|b| b.details.is_some());
        self.occupied.insert(ip);
        while let Some(free) = self.next_free.filter(|a| self.occupied.contains(a)) {
            self.next_free = free.successor().filter(|a| self.contains(*a));
        }

        let ttl = if details.is_some() {
            Duration::from_secs(self.life.into())
        } else {
            OFFER_TIMEOUT
        };
        let lease = Binding {
            ip,
            started: Local::now(),
            deadline: Instant::now() + ttl,
            details,
        };
        if let Some(data) = lease.info(id, self.life) {
            self.notify(if renewal { "update" } else { "add" }, data);
        }
        self.deadlines.insert((lease.deadline, id.to_owned()));
        self.clients.insert(id.to_owned(), lease);
        Some(ip)
    }
}
