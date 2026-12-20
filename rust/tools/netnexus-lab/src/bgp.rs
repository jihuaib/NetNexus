//! Interactive test peer. CLI events expose the packet as transmitted, including
//! repeated attributes and wire order which a routing table would normalize.
mod extensions;
mod link_state;
mod open;
mod routes;
mod update;

use anyhow::{ensure, Result};
use netnexus_bgp_codec::{
    self as bgp, add_path, afi, capability, message, safi, AddressFamily, Capability, Context,
    Message, Open,
};
use serde_json::{json, Value};
use std::{
    io::{self, Read, Write},
    net::{Shutdown, TcpStream},
};

const DEFAULT_AS: u32 = 100;
const DEFAULT_HOLD: u16 = 90;
const DEFAULT_ID: &str = "192.0.2.2";
const LOCAL: &str = "127.0.0.1";

fn family(name: &str) -> Result<AddressFamily> {
    let (afi, safi) = match name {
        "ipv4-unc" => (afi::IPV4, safi::UNICAST),
        "ipv6-unc" => (afi::IPV6, safi::UNICAST),
        "ipv4-label" => (afi::IPV4, safi::LABELED_UNICAST),
        "ipv4-multicast" => (afi::IPV4, safi::MULTICAST),
        "ipv6-multicast" => (afi::IPV6, safi::MULTICAST),
        "ipv4-unreachability" => (afi::IPV4, safi::UNREACHABILITY),
        "ipv6-unreachability" => (afi::IPV6, safi::UNREACHABILITY),
        "ipv4-mdt" => (afi::IPV4, safi::MDT),
        "ipv4-mvpn" => (afi::IPV4, safi::MVPN),
        "ipv6-mvpn" => (afi::IPV6, safi::MVPN),
        "ipv4-qp" => (afi::IPV4, safi::QP),
        "ipv6-qp" => (afi::IPV6, safi::QP),
        "link-state" => (afi::LINK_STATE, safi::LINK_STATE),
        "link-state-vpn" => (afi::LINK_STATE, safi::LINK_STATE_VPN),
        "ipv4-sr-policy" => (afi::IPV4, safi::SR_POLICY),
        "ipv6-sr-policy" => (afi::IPV6, safi::SR_POLICY),
        _ => anyhow::bail!("Unsupported address family: {name}"),
    };
    Ok(AddressFamily { afi, safi })
}

struct Options {
    host: String,
    port: u16,
    open: Open,
    families: Vec<String>,
    add_path: Vec<String>,
    extended: bool,
    unreach_code: u8,
    once: bool,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self> {
        let flag = |key: &str| args.iter().any(|a| a == key);
        let get = |key: &str| {
            args.windows(2)
                .find(|pair| pair[0] == key && !pair[1].is_empty())
                .map(|x| x[1].as_str())
                .or_else(|| {
                    args.iter()
                        .find_map(|a| a.strip_prefix(key)?.strip_prefix('='))
                })
        };
        let list = |key: &str| {
            args.iter()
                .enumerate()
                .filter_map(|(i, a)| {
                    if a == key {
                        args.get(i + 1).map(String::as_str)
                    } else {
                        a.strip_prefix(key)?.strip_prefix('=')
                    }
                })
                .flat_map(|s| s.split(','))
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
        };
        let mut families = list("--address-family");
        if families.is_empty() {
            families.push("ipv4-unc".into());
        }
        let add_path = list("--add-path-address-family");
        let unreach_code = get("--unreachability-code")
            .map(str::parse)
            .transpose()?
            .unwrap_or(capability::ENHANCED_UNREACHABILITY);
        let extended = flag("--extended-next-hop");
        let mut open = Open {
            asn: get("--local-as")
                .map(str::parse)
                .transpose()?
                .unwrap_or(DEFAULT_AS),
            router_id: get("--router-id").unwrap_or(DEFAULT_ID).parse()?,
            hold_time: get("--hold-time")
                .map(str::parse)
                .transpose()?
                .unwrap_or(DEFAULT_HOLD),
            families: families
                .iter()
                .map(|name| family(name))
                .collect::<Result<_>>()?,
            four_octet_asns: true,
            add_path: add_path
                .iter()
                .map(|name| Ok((family(name)?, add_path::RECEIVE)))
                .collect::<Result<_>>()?,
            route_refresh: true,
            ..Open::default()
        };
        if extended {
            open.extended_next_hop = open
                .families
                .iter()
                .filter(|f| f.afi == afi::IPV4)
                .map(|f| (*f, afi::IPV6))
                .collect();
        }
        if open.families.iter().any(|f| f.safi == safi::UNREACHABILITY) {
            open.unknown.push(Capability {
                code: unreach_code,
                value: vec![if flag("--unreachability-aggregation") {
                    capability::AGGREGATION
                } else {
                    0
                }],
            });
        }
        Ok(Self {
            host: get("--host").unwrap_or(LOCAL).into(),
            port: get("--port")
                .map(str::parse)
                .transpose()?
                .unwrap_or(bgp::DEFAULT_PORT),
            open,
            families,
            add_path,
            extended,
            unreach_code,
            once: flag("--once"),
        })
    }

    fn packet(&self) -> Result<Vec<u8>> {
        let mut caps = self.open.capabilities()?;
        caps.sort_by_key(|cap| match cap.code {
            _ if self.open.unknown.contains(cap) => 1,
            capability::MULTIPROTOCOL => 0,
            capability::ROUTE_REFRESH => 2,
            capability::FOUR_OCTET_ASN => 3,
            capability::ADD_PATH => 4,
            capability::EXTENDED_NEXT_HOP => 5,
            _ => 1,
        });
        // The standalone peer historically saturated the short AS field.
        self.open
            .encode_packed(u16::try_from(self.open.asn).unwrap_or(u16::MAX), &caps)
    }
}

fn emit(event: &str, mut data: Value) -> Result<()> {
    data["event"] = json!(event);
    let mut out = io::stdout().lock();
    writeln!(out, "{data}")?;
    out.flush()?;
    Ok(())
}

fn read_frame(socket: &mut impl Read) -> Result<Option<Vec<u8>>> {
    let mut header = [0; bgp::HEADER_LEN];
    if let Err(err) = socket.read_exact(&mut header) {
        if err.kind() == io::ErrorKind::UnexpectedEof {
            return Ok(None);
        }
        return Err(err.into());
    }
    // Keep malformed but bounded messages visible to the diagnostic peer.
    let size = netnexus_wire::word(&mut &header[bgp::MARKER.len()..])?;
    ensure!(size >= bgp::HEADER_LEN, "invalid BGP message length {size}");
    let mut frame = header.to_vec();
    frame.resize(size, 0);
    socket.read_exact(&mut frame[bgp::HEADER_LEN..])?;
    Ok(Some(frame))
}

fn inspect(frame: &[u8], ctx: &Context, code: u8) -> Result<(String, Option<Value>)> {
    let len = frame.len();
    let kind = frame[bgp::TYPE_OFFSET];
    if !frame.starts_with(&bgp::MARKER) {
        anyhow::bail!("Invalid BGP marker")
    }
    if kind == message::KEEPALIVE && len != bgp::HEADER_LEN {
        anyhow::bail!("BGP KEEPALIVE must contain only its header")
    }
    if !matches!(
        kind,
        message::OPEN
            | message::UPDATE
            | message::NOTIFICATION
            | message::KEEPALIVE
            | message::ROUTE_REFRESH
    ) {
        return Ok((
            format!("BGP UNKNOWN Message ({len} bytes)\nInvalid: Unknown packet type: {kind}"),
            None,
        ));
    }
    bgp::monitored_frame_length(frame).map_err(|_| {
        anyhow::anyhow!("Invalid BGP message length {len} for type {kind}: got {len}")
    })?;
    match kind {
        message::OPEN => open::inspect(frame, code),
        _ => Ok((match bgp::decode_message(frame,ctx)? {
            Message::Keepalive => format!("BGP KEEPALIVE Message ({len} bytes)"),
            Message::Notification{code,subcode,..} => format!("BGP NOTIFICATION Message ({len} bytes)\nError: {}\nError Code: {code}\nError Subcode: {subcode}",bgp::summary::notification(code,subcode)),
            Message::RouteRefresh(f) => format!("BGP ROUTE_REFRESH Message ({len} bytes)\nAddress Family: {}\nSubsequent Address Family: {}",open::afi_name(f.afi),open::safi_name(f.safi)),
            _ => unreachable!()
        },None))
    }
}

#[derive(Default)]
struct Session {
    established: bool,
    updates: u64,
}

impl Session {
    fn exchange(&mut self, options: &Options) -> Result<()> {
        let mut socket =
            TcpStream::connect((options.host.as_str(), options.port)).map_err(|e| {
                match e.kind() {
                    io::ErrorKind::ConnectionRefused => {
                        anyhow::anyhow!("connect ECONNREFUSED {}:{}", options.host, options.port)
                    }
                    _ => e.into(),
                }
            })?;
        emit(
            "connected",
            json!({"host":options.host,"port":options.port}),
        )?;
        socket.write_all(&options.packet()?)?;
        let open = &options.open;
        emit(
            "sent-open",
            json!({"localAs":open.asn,"routerId":open.router_id,"holdTime":open.hold_time,
            "addressFamilies":options.families,"addPathAddressFamilies":options.add_path,"extendedNextHop":options.extended}),
        )?;
        let mut replied = false;
        let mut ctx = Context {
            four_octet_asns: true,
            add_path: open.add_path.iter().map(|(f, _)| *f).collect(),
        };
        while let Some(frame) = read_frame(&mut socket)? {
            let kind = frame[bgp::TYPE_OFFSET];
            let len = frame.len();
            let mut fields = update::empty();
            let result = if kind == message::UPDATE
                && frame.starts_with(&bgp::MARKER)
                && len >= bgp::HEADER_LEN + bgp::UPDATE_FIXED_LEN
            {
                update::inspect(&frame, &ctx, &mut fields).map(|s| (s, None))
            } else {
                inspect(&frame, &ctx, options.unreach_code)
            };
            let (summary, caps) = result.unwrap_or_else(|err| {
                fields = update::empty();
                fields["valid"] = json!(false);
                fields["error"] = json!(err.to_string());
                (format!("Invalid BGP packet: {err}"), None)
            });
            let mut event = json!({"type":kind,"length":len,"summary":summary});
            if let Some(caps) = caps {
                ctx.four_octet_asns = caps.as_array().is_some_and(|items| {
                    items
                        .iter()
                        .any(|c| c["code"] == capability::FOUR_OCTET_ASN)
                });
                event["capabilities"] = caps;
            }
            emit("received-packet", event)?;
            match kind {
                message::OPEN if !replied => {
                    socket.write_all(&bgp::encode_message(&Message::Keepalive, &ctx)?)?;
                    emit("sent-keepalive", json!({}))?;
                    replied = true;
                }
                message::KEEPALIVE if !self.established => {
                    self.established = true;
                    emit("established", json!({}))?;
                }
                message::UPDATE => {
                    self.updates += 1;
                    fields["updateCount"] = json!(self.updates);
                    fields["length"] = json!(len);
                    fields["summary"] = json!(summary);
                    emit("received-update", fields)?;
                    if options.once && self.updates == 1 {
                        socket.shutdown(Shutdown::Write)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

pub fn run(args: &[String]) -> Result<()> {
    let options = Options::parse(args).map_err(|e| {
        let _ = emit("error", json!({"message":e.to_string()}));
        anyhow::anyhow!("")
    })?;
    let mut session = Session::default();
    let result = session.exchange(&options);
    if let Err(err) = &result {
        emit("error", json!({"message":err.to_string()}))?;
    }
    emit("closed", json!({"updateCount":session.updates}))?;
    ensure!(
        result.is_ok() && session.established && session.updates > 0,
        ""
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_open_retains_order_and_custom_capability() -> Result<()> {
        let args = [
            "--address-family=IPv4-UNC,ipv6-unreachability",
            "--address-family",
            "ipv4-label",
            "--add-path-address-family",
            "ipv4-unc",
            "--extended-next-hop",
            "--unreachability-code=251",
            "--unreachability-aggregation",
            "--local-as",
            "4200000000",
        ]
        .map(String::from);
        let options = Options::parse(&args)?;
        let packet = options.packet()?;
        let (text, caps) = open::inspect(&packet, options.unreach_code)?;
        assert!(text.contains("AS: 65535"));
        let caps = caps.unwrap();
        assert_eq!(caps[3], json!({"code":251,"length":1,"aggregation":true}));
        assert_eq!(caps[5]["as4"], 4200000000u64);
        assert_eq!(caps[6]["addPaths"][0]["sendReceive"], add_path::RECEIVE);
        assert_eq!(caps[7]["nextHops"].as_array().unwrap().len(), 2);
        assert!(Options::parse(&["--address-family=bad".into()]).is_err());
        Ok(())
    }

    #[test]
    fn diagnostics_keep_order_and_identity_of_repeated_attributes() -> Result<()> {
        let frame = hex::decode(
            "ffffffffffffffffffffffffffffffff0025020000000e8004040000000a80040400000014",
        )?;
        let mut event = update::empty();
        update::inspect(&frame, &Context::default(), &mut event)?;
        assert_eq!(event["pathAttrTypes"], json!([4, 4]));
        assert_eq!(event["pathAttributes"][0]["med"], 10);
        assert_eq!(event["pathAttributes"][1]["med"], 20);
        assert!(read_frame(&mut &frame[..bgp::HEADER_LEN - 1])?.is_none());
        Ok(())
    }

    #[test]
    fn invalid_fields_survive_packet_inspection_without_entering_the_rib() -> Result<()> {
        let frame = hex::decode(
            "ffffffffffffffffffffffffffffffff002502000101000a400101ff400303010203180102",
        )?;
        let mut event = update::empty();
        let ctx = Context::default();
        let text = update::inspect(&frame, &ctx, &mut event)?;
        assert_eq!(event["valid"], false);
        assert_eq!(event["pathAttributes"][0]["valueHex"], "ff");
        assert_eq!(event["nlri"][0]["prefix"], "1.2.0.0");
        assert_eq!(event["withdrawnRoutes"][0]["length"], 1);
        assert!(text.contains("ORIGIN: ORIGIN value is invalid"));
        assert!(text.contains("NEXT_HOP: Invalid attribute length 3"));
        assert!(text.contains("Withdrawn route 1: prefix is truncated"));
        assert!(bgp::decode_message(&frame, &ctx).is_err());
        Ok(())
    }

    #[test]
    fn capture_can_fall_back_to_an_unambiguous_legacy_prefix() -> Result<()> {
        let ctx = Context {
            add_path: vec![AddressFamily::IPV4_UNICAST],
            ..Context::default()
        };
        let frame = hex::decode("ffffffffffffffffffffffffffffffff001b020000000018c00002")?;
        let mut event = update::empty();
        update::inspect(&frame, &ctx, &mut event)?;
        assert_eq!(event["valid"], true);
        assert_eq!(
            event["nlri"][0],
            json!({"prefix":"192.0.2.0","length":24,"pathId":0,"warnings":["ADD-PATH parsing context did not match NLRI length; parsed as non-ADD-PATH and ignored Path Identifier"]})
        );
        assert!(bgp::decode_message(&frame, &ctx).is_err());
        Ok(())
    }
}
