//! SNMPv1 enterprise-specific and SNMPv2c notifications for the Trap monitor.
use super::wire::{self, Binding, Value};
use crate::transfer_utils::{self, resolve};
use anyhow::{Context, Result};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::Duration,
};
use tokio::{net::UdpSocket, time::sleep};

const TRAP_PORT: u16 = 162;
const COMMUNITY: &str = "public";
const ENTERPRISE_SPECIFIC: i32 = 6;
const UPTIME: i32 = 12_345;
const NOTIFICATION: &[u32] = &[1, 3, 6, 1, 4, 1, 9999, 1, 1, 1];
const V2_MESSAGE: &[u32] = &[1, 3, 6, 1, 4, 1, 9999, 1, 1, 2];
const BULK_PREFIX: &[u32] = &[1, 3, 6, 1, 4, 1, 9999, 1, 2];
const SYS_UP_TIME: &[u32] = &[1, 3, 6, 1, 2, 1, 1, 3, 0];
const SNMP_TRAP_OID: &[u32] = &[1, 3, 6, 1, 6, 3, 1, 1, 4, 1, 0];
const MAX_BULK_BINDINGS: u32 = 500;
const REQUEST_ID_RANGE: u32 = 100_000_000;
const BETWEEN_TRAPS: Duration = Duration::from_secs(1);

fn v1(ip: IpAddr) -> Vec<u8> {
    let agent = match ip {
        IpAddr::V4(addr) => addr,
        IpAddr::V6(_) => Ipv4Addr::LOCALHOST,
    };
    let (specific, enterprise) = NOTIFICATION.split_last().unwrap();
    let mut header = Vec::new();
    Value::oid(enterprise).encode(&mut header);
    Value {
        tag: wire::IP_ADDRESS,
        data: agent.octets().to_vec(),
    }
    .encode(&mut header);
    Value::number(wire::INTEGER, ENTERPRISE_SPECIFIC).encode(&mut header);
    Value::number(wire::INTEGER, *specific as i32).encode(&mut header);
    Value::number(wire::TIMETICKS, UPTIME).encode(&mut header);
    wire::message(
        wire::V1,
        COMMUNITY.as_bytes(),
        wire::TRAP,
        header,
        &[Binding::new(
            NOTIFICATION,
            Value::octets("Test SNMPv1 Trap"),
        )],
    )
}

pub(super) fn v2(count: u32) -> Result<Vec<u8>> {
    let mut bindings = vec![
        Binding::new(SYS_UP_TIME, Value::number(wire::TIMETICKS, UPTIME)),
        Binding::new(SNMP_TRAP_OID, Value::oid(NOTIFICATION)),
    ];
    if count == 0 {
        bindings.push(Binding::new(V2_MESSAGE, Value::octets("Test SNMPv2c Trap")));
    }
    for index in 1..=count {
        let message = format!("Bulk varbind {index:03} - Trap detail scroll test");
        let oid = [BULK_PREFIX, &[index]].concat();
        bindings.push(Binding {
            oid,
            value: Value::octets(&message),
        });
    }
    let id = getrandom::u32().map_err(|e| anyhow::anyhow!("{e}"))? % REQUEST_ID_RANGE;
    Ok(wire::message(
        wire::V2C,
        COMMUNITY.as_bytes(),
        wire::TRAP_V2,
        wire::pdu_header(id as i32, 0, 0),
        &bindings,
    ))
}

async fn send(target: SocketAddr, bytes: &[u8], name: &str) -> Result<()> {
    let local = if target.is_ipv6() {
        "[::]:0"
    } else {
        "0.0.0.0:0"
    };
    UdpSocket::bind(local).await?.send_to(bytes, target).await?;
    println!("✓ 发送{name} Trap成功");
    Ok(())
}

pub fn run(args: &[String]) -> Result<()> {
    let host = args
        .first()
        .filter(|s| !s.is_empty())
        .map(String::as_str)
        .unwrap_or("127.0.0.1");
    let port = super::port(args.get(1).into_iter(), TRAP_PORT)?;
    let count = args
        .get(2)
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0)
        .min(MAX_BULK_BINDINGS);
    println!("SNMP Trap 测试脚本");
    println!("目标地址: {host}:{port}");
    println!("Community: {COMMUNITY}");
    if count == 0 {
        println!("大量变量绑定: 不发送");
    } else {
        println!("大量变量绑定: {count} 个");
    }
    println!("-----------------------------------");
    println!("开始发送测试Trap...\n");
    transfer_utils::run(async {
        println!("1. 发送SNMPv1 Trap");
        let addr = resolve(host, port, host.contains(':')).await?;
        send(addr, &v1(addr.ip()), "SNMPv1").await?;
        sleep(BETWEEN_TRAPS).await;
        println!("\n2. 发送SNMPv2c Trap");
        send(addr, &v2(0)?, "SNMPv2c").await?;
        if count > 0 {
            sleep(BETWEEN_TRAPS).await;
            println!("\n3. 发送SNMPv2c 大量变量绑定Trap ({count} 个自定义变量)");
            send(addr, &v2(count)?, "SNMPv2c Bulk").await?;
        }
        println!("\n-----------------------------------");
        println!("✓ 所有测试Trap发送完成");
        println!("请检查 NetNexus 的 SNMP Trap 监控页面");
        println!("如果页面没有记录，请确认 SNMP 服务已启动、Community匹配、目标端口与配置一致");
        Ok(())
    })
    .context("\n❌ 测试失败")
}
