use crate::{wire, Config, State};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Value};
use socket2::{Domain, Socket, Type};
use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::net::UdpSocket;

const MICROS_PER_MILLI: i64 = 1_000;
const DATAGRAM_BYTES: usize = u16::MAX as usize;
const RECEIVE_RETRY: Duration = Duration::from_millis(100);

fn listen(address: SocketAddr) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::for_address(address), Type::DGRAM, None)?;
    if address.is_ipv6() {
        socket.set_only_v6(true)?;
    }
    socket.set_nonblocking(true)?;
    socket.bind(&address.into())?;
    UdpSocket::from_std(socket.into())
}

pub(super) fn bind(loopback: bool, port: u16) -> Result<Vec<UdpSocket>, String> {
    let v4 = if loopback {
        Ipv4Addr::LOCALHOST
    } else {
        Ipv4Addr::UNSPECIFIED
    };
    let v6 = if loopback {
        Ipv6Addr::LOCALHOST
    } else {
        Ipv6Addr::UNSPECIFIED
    };
    let mut sockets =
        vec![listen((v4, port).into())
            .map_err(|error| format!("NTP 无法绑定 UDP {port}，{error}"))?];
    match listen((v6, port).into()) {
        Ok(socket) => sockets.push(socket),
        Err(error) => tracing::warn!(%error, port, "NTP IPv6 未启动"),
    }
    Ok(sockets)
}

fn iso(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms)
        .map(|time| time.to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_else(|| "-".into())
}

async fn handle(socket: &UdpSocket, peer: SocketAddr, packet: &[u8], config: &Config) -> Value {
    let arrived = Utc::now();
    let now = arrived.timestamp_millis();
    let mut row = json!({
        "timestamp":iso(now), "clientAddress":peer.ip().to_string(), "clientPort":peer.port(),
        "ipVersion":if peer.is_ipv6() { "IPv6" } else { "IPv4" }, "packetLength":packet.len(),
        "version":"-", "mode":"-", "modeName":"-", "originateTime":"-", "receiveTime":"-",
        "transmitTime":"-", "clientTransmitTime":"-"
    });
    let Some(request) = wire::Request::parse(packet) else {
        row["status"] = "error".into();
        row["message"] = format!(
            "报文长度不足 {} 字节，收到 {} 字节",
            wire::HEADER_BYTES,
            packet.len()
        )
        .into();
        return row;
    };
    row["mode"] = request.mode.into();
    row["modeName"] = request.mode_name().into();
    row["leapIndicator"] = request.leap.into();
    if let Some(client) = request.client_time(now) {
        row["clientTransmitTime"] = iso(client).into();
    }
    if request.mode != wire::CLIENT {
        row["version"] = request.version.into();
        row["status"] = "ignored".into();
        row["message"] = "仅响应 Client 模式请求".into();
        return row;
    }
    let offset = (config.time_offset_ms * MICROS_PER_MILLI as f64).round() as i64;
    let received = arrived.timestamp_micros() + offset;
    let sent = Utc::now().timestamp_micros() + offset;
    let response = request.reply(config, received, sent);
    match socket.send_to(&response, peer).await {
        Ok(_) => {
            row["status"] = "replied".into();
            row["message"] = "已成功响应客户端请求".into();
        }
        Err(error) => {
            row["status"] = "error".into();
            row["message"] = format!("响应发送失败，{error}").into();
        }
    }
    row["version"] = request.response_version().into();
    row["originateTime"] = row["clientTransmitTime"].clone();
    row["receiveTime"] = iso(received / MICROS_PER_MILLI).into();
    row["transmitTime"] = iso(sent / MICROS_PER_MILLI).into();
    row
}

pub(super) async fn serve(socket: UdpSocket, config: Config, state: Arc<State>) {
    let mut buffer = vec![0; DATAGRAM_BYTES];
    loop {
        match socket.recv_from(&mut buffer).await {
            Ok((len, peer)) => {
                state
                    .record(handle(&socket, peer, &buffer[..len], &config).await)
                    .await
            }
            Err(error) => {
                tracing::warn!(%error, "NTP 接收失败");
                tokio::time::sleep(RECEIVE_RETRY).await;
            }
        }
    }
}
