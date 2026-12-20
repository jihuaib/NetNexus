//! The embedded host and the protocol child use the same listener operations.
mod snmp;
use netnexus_contracts::Kind;
use netnexus_dhcp::Dhcp;
use netnexus_hwtacacs::Hwtacacs;
use netnexus_ntp::Ntp;
use netnexus_radius::Radius;
use netnexus_snmp::Snmp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
pub use snmp::SnmpAction;
use std::path::Path;
use tokio::sync::broadcast;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Protocol {
    Dhcp,
    Ntp,
    Radius,
    Hwtacacs,
    Snmp,
}

impl Protocol {
    pub const ALL: [Self; 5] = [
        Self::Dhcp,
        Self::Ntp,
        Self::Radius,
        Self::Hwtacacs,
        Self::Snmp,
    ];

    pub fn kind(self) -> Kind {
        match self {
            Self::Dhcp => Kind::Dhcp,
            Self::Ntp => Kind::Ntp,
            Self::Radius => Kind::Radius,
            Self::Hwtacacs => Kind::Hwtacacs,
            Self::Snmp => Kind::Snmp,
        }
    }

    pub fn from_kind(kind: Kind) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.kind() == kind)
    }

    pub fn path(self, op: &Operation) -> String {
        format!("/api/v2/{}/{}", self.kind().name(), op.resource())
    }

    pub fn event(self) -> &'static str {
        match self {
            Self::Dhcp => "dhcp:event",
            Self::Ntp => "ntp:event",
            Self::Radius => "radius:event",
            Self::Hwtacacs => "hwtacacs:event",
            Self::Snmp => "snmp:event",
        }
    }

    pub fn status_event(self) -> u8 {
        match self {
            Self::Dhcp => netnexus_dhcp::SERVER_STATUS,
            Self::Ntp => netnexus_ntp::SERVER_STATUS,
            Self::Radius => netnexus_radius::SERVER_STATUS,
            Self::Hwtacacs => netnexus_hwtacacs::SERVER_STATUS,
            Self::Snmp => netnexus_snmp::RUNTIME_EVT,
        }
    }

    pub fn validate(self, config: &Value) -> Result<(), String> {
        match self {
            Self::Dhcp => netnexus_dhcp::validate(config),
            Self::Ntp => netnexus_ntp::validate(config),
            Self::Radius => netnexus_radius::validate(config),
            Self::Hwtacacs => netnexus_hwtacacs::validate(config),
            Self::Snmp => netnexus_snmp::validate(config),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lease {
    pub version: u8,
    pub id: String,
}

pub enum Operation {
    Leases,
    Release(Lease),
    Requests,
    Clear,
    Sessions,
    Snmp(SnmpAction, Value),
}

impl Operation {
    pub fn resource(&self) -> &'static str {
        match self {
            Self::Leases | Self::Release(_) => "leases",
            Self::Requests | Self::Clear => "requests",
            Self::Sessions => "sessions",
            Self::Snmp(action, _) => action.resource(),
        }
    }

    pub fn stopped(&self) -> Result<Value, String> {
        match self {
            Self::Release(_) => Err("DHCP 服务未启动".into()),
            Self::Clear => Ok(Value::Null),
            Self::Snmp(..) => Err("请先启动 SNMP 进程".into()),
            _ => Ok(Value::Array(Vec::new())),
        }
    }
}

pub enum Server {
    Dhcp(Dhcp),
    Ntp(Ntp),
    Radius(Radius),
    Hwtacacs(Hwtacacs),
    Snmp(Snmp),
}

impl Server {
    pub fn new(protocol: Protocol, loopback: bool, root: &Path) -> Self {
        match protocol {
            Protocol::Dhcp => Self::Dhcp(Dhcp::new(loopback)),
            Protocol::Ntp => Self::Ntp(Ntp::new(loopback)),
            Protocol::Radius => Self::Radius(Radius::new(loopback)),
            Protocol::Hwtacacs => Self::Hwtacacs(Hwtacacs::new(loopback)),
            Protocol::Snmp => Self::Snmp(Snmp::new(loopback, root.to_owned())),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        match self {
            Self::Dhcp(s) => s.subscribe(),
            Self::Ntp(s) => s.subscribe(),
            Self::Radius(s) => s.subscribe(),
            Self::Hwtacacs(s) => s.subscribe(),
            Self::Snmp(s) => s.subscribe(),
        }
    }

    pub async fn start(&self, config: Value) -> Result<(), String> {
        match self {
            Self::Dhcp(s) => s.start(config).await,
            Self::Ntp(s) => s.start(config).await,
            Self::Radius(s) => s.start(config).await,
            Self::Hwtacacs(s) => s.start(config).await,
            Self::Snmp(s) => s.start(config).await,
        }
    }

    pub async fn stop(&self) -> Result<(), String> {
        match self {
            Self::Dhcp(s) => s.stop().await,
            Self::Ntp(s) => s.stop().await,
            Self::Radius(s) => s.stop().await,
            Self::Hwtacacs(s) => s.stop().await,
            Self::Snmp(s) => s.stop().await,
        }
    }

    pub async fn snapshot(&self) -> Value {
        match self {
            Self::Dhcp(s) => s.snapshot().await,
            Self::Ntp(s) => s.snapshot().await,
            Self::Radius(s) => s.snapshot().await,
            Self::Hwtacacs(s) => s.snapshot().await,
            Self::Snmp(s) => s.snapshot().await,
        }
    }

    pub async fn perform(&self, op: Operation) -> Result<Value, String> {
        use Operation::*;
        match (self, op) {
            (Self::Snmp(s), Snmp(action, input)) => return s.operation(action.name(), input).await,
            (Self::Dhcp(s), Leases) => return Ok(s.leases().await),
            (Self::Dhcp(s), Release(Lease { version: 4, id })) => s.release(false, id).await?,
            (Self::Dhcp(s), Release(Lease { version: 6, id })) => s.release(true, id).await?,
            (Self::Ntp(s), Requests) => return Ok(s.requests().await),
            (Self::Radius(s), Requests) => return Ok(s.requests().await),
            (Self::Hwtacacs(s), Requests) => return Ok(s.requests().await),
            (Self::Radius(s), Sessions) => return Ok(s.sessions().await),
            (Self::Hwtacacs(s), Sessions) => return Ok(s.sessions().await),
            (Self::Ntp(s), Clear) => s.clear().await?,
            (Self::Radius(s), Clear) => s.clear().await?,
            (Self::Hwtacacs(s), Clear) => s.clear().await?,
            _ => return Err("不支持的服务操作或地址版本".into()),
        }
        Ok(Value::Null)
    }
}

pub mod snmp_event {
    pub use netnexus_snmp::{
        HISTORY_CLEARED, RUNTIME_EVT, SERVER_STATUS, STATS_UPDATED, TRAP_BATCH_RECEIVED, TRAP_EVT,
    };
}
