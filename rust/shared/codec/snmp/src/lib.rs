//! Adapt async-snmp notifications and typed variables without owning sockets.
mod binding;
mod config;

pub use async_snmp::ber::context::{END_OF_MIB_VIEW, NO_SUCH_INSTANCE, NO_SUCH_OBJECT};
pub use async_snmp::UDP_RECEIVE_BUFFER_SIZE as MAX_DATAGRAM;
pub use binding::{binding, set_value};
pub use config::DEFAULT_COMMUNITY;

use anyhow::{anyhow, bail, Context, Result};
use async_snmp::{
    notification::oids, EncodedInformResponse, EndpointId, LocalEngine, Notification as Received,
    NotificationAdmissionDecision, NotificationProcessResult, NotificationProcessor, PduType,
    PrivProtocol, ProcessingInput, ProcessingLimits, ReceiveCapacityRegistration,
    ReceivedMessageInfo, ReceivedPacket, UsmSecurityContext, UsmUser, UsmUserEntry, Value as Smi,
    VarBind, Version,
};
use bytes::Bytes;
use config::Policy;
use serde_json::{json, Value};
use std::net::{Ipv4Addr, SocketAddr};
use tokio::time::Instant;

pub struct Receiver {
    processor: NotificationProcessor,
    ipv4: EndpointId,
    ipv6: EndpointId,
    v3_enabled: bool,
    _capacity: Option<ReceiveCapacityRegistration>,
}

pub struct Notification {
    pub trap: Option<Value>,
    pub reply: Option<Vec<u8>>,
}

pub fn validate(config: &Value) -> Result<()> {
    Policy::parse(config).map(|_| ())
}

impl Receiver {
    /// The worker supplies its exclusively owned persisted engine for SNMPv3.
    /// USM keys and remote timeliness are shared across IPv4 and IPv6.
    pub fn new(config: &Value, engine: Option<LocalEngine>) -> Result<Self> {
        let policy = Policy::parse(config)?;
        let community_enabled = policy.community.is_some();
        let level = policy.user.as_ref().map(UsmUser::maximum_security_level);
        let mut builder = NotificationProcessor::builder().admission_policy(move |input| {
            // No configured communities would otherwise mean "accept any".
            // A USM user's capabilities alone also permit lower security levels.
            let allowed = match input.version {
                Version::V1 | Version::V2c => community_enabled,
                Version::V3 => level.is_some() && input.security_level == level,
                _ => false,
            };
            if allowed {
                NotificationAdmissionDecision::Admit
            } else {
                NotificationAdmissionDecision::Reject
            }
        });
        if let Some(community) = policy.community {
            builder = builder.community(community);
        }
        let mut capacity = None;
        if let Some(user) = policy.user {
            let engine = engine.context("未提供 SNMPv3 引擎")?;
            if user.priv_protocol() == Some(PrivProtocol::Des) {
                config::prepare_des(&engine)?;
            }
            // Informs name this receiver's engine, traps name the remote originator.
            let context = UsmSecurityContext::new([
                UsmUserEntry::for_engine(engine.engine_id().to_vec(), user.clone())?,
                UsmUserEntry::new(user),
            ])
            .map_err(|_| anyhow!("SNMPv3 用户配置无效"))?;
            capacity = Some(
                engine.register_receive_capacity(ProcessingLimits::UDP.receive().advertised()),
            );
            builder = builder.local_engine(engine).security_context(context);
        }
        Ok(Self {
            processor: builder
                .build()
                .map_err(|_| anyhow!("无法初始化 SNMP Trap 接收器"))?,
            ipv4: EndpointId::new(),
            ipv6: EndpointId::new(),
            v3_enabled: level.is_some(),
            _capacity: capacity,
        })
    }

    pub fn receive(
        &self,
        packet: &[u8],
        local: SocketAddr,
        peer: SocketAddr,
    ) -> Result<Notification> {
        let endpoint = if local.is_ipv6() {
            self.ipv6
        } else {
            self.ipv4
        };
        let info =
            ReceivedMessageInfo::udp(endpoint, local, peer, None, Instant::now(), packet.len());
        let packet = ReceivedPacket::new(Bytes::copy_from_slice(packet), info);
        let input = ProcessingInput::new(packet, ProcessingLimits::UDP)
            .map_err(|_| anyhow!("SNMP 数据报长度无效"))?;
        let result = self
            .processor
            .process(input)
            .map_err(|_| anyhow!("SNMP 通知报文无效"))?;
        let (trap, reply) = match result {
            NotificationProcessResult::Accepted(accepted) => {
                let trap = describe(&accepted.notification, accepted.wire_identity.request_id)?;
                let reply = accepted
                    .inform_response
                    .map(|response| response.encode())
                    .transpose()
                    .map_err(|_| anyhow!("SNMP Inform 响应编码失败"))?
                    .and_then(EncodedInformResponse::into_bytes);
                (Some(trap), reply)
            }
            NotificationProcessResult::InformTooBig { response } => (None, response),
            // Discovery and USM reports are directed back to the sender only.
            NotificationProcessResult::UsmFailed {
                report: Some(report),
                ..
            } if self.v3_enabled => (None, Some(report)),
            NotificationProcessResult::UsmFailed { .. } => bail!("SNMPv3 安全验证失败"),
            NotificationProcessResult::RemoteNotInTimeWindow => bail!("SNMPv3 消息已超出时间窗口"),
            _ => bail!("SNMP 通知版本、认证或安全级别不匹配"),
        };
        Ok(Notification {
            trap,
            reply: reply.map(|bytes| bytes.to_vec()),
        })
    }
}

fn describe(notification: &Received, request_id: Option<i32>) -> Result<Value> {
    let version = match notification.version() {
        Version::V1 => "v1",
        Version::V2c => "v2c",
        Version::V3 => "v3",
        _ => bail!("不支持的 SNMP 版本"),
    };
    let (kind, name, description) = if notification.version() == Version::V1 {
        (PduType::TrapV1, "Trap", "SNMPv1 Trap")
    } else if notification.is_confirmed() {
        (PduType::InformRequest, "InformRequest", "Inform Request")
    } else {
        (PduType::TrapV2, "TrapV2", "SNMPv2 Trap")
    };
    let trap_oid = notification
        .trap_oid()
        .map_err(|_| anyhow!("Trap OID 无效"))?;
    let mut result = json!({
        "version": version,
        "pduType": kind.tag(),
        "pduTypeName": name,
        "requestId": request_id.unwrap_or_default(),
        "trapType": description,
        "trapOid": trap_oid.to_string(),
        "enterpriseOid": trap_oid.to_string(),
        "uptime": notification.uptime(),
        "status": "received",
        "rawData": null,
    });
    let mut variables = Vec::new();
    if let Received::TrapV1 { trap, .. } = notification {
        result["enterpriseOid"] = trap.enterprise().to_string().into();
        result["specificType"] = trap.specific_trap().into();
        result["genericType"] = trap.generic_trap().as_i32().into();
        result["agentAddr"] = Ipv4Addr::from(trap.agent_addr()).to_string().into();
    } else {
        // async-snmp separates the mandatory prefix from the additional bindings.
        // Preserve all rows for the existing Trap detail and MIB views.
        variables.push(binding(&VarBind::new(
            oids::sys_uptime(),
            Smi::TimeTicks(notification.uptime()),
        ))?);
        variables.push(binding(&VarBind::new(
            oids::snmp_trap_oid(),
            Smi::ObjectIdentifier(trap_oid),
        ))?);
    }
    if let Received::TrapV3 { context_name, .. } | Received::InformV3 { context_name, .. } =
        notification
    {
        result["contextName"] = String::from_utf8_lossy(context_name).into_owned().into();
    }
    for varbind in notification.varbinds() {
        variables.push(binding(varbind)?);
    }
    result["varbinds"] = variables.into();
    Ok(result)
}
