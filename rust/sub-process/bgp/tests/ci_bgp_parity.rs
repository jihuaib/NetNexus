//! Additional public API parity checks. The peer is a real loopback TCP stream;
//! end-of-RIB and KEEPALIVE frames are deterministic write barriers.
use anyhow::Result;
use netnexus_bgp::Bgp;
use netnexus_bgp_codec::{
    self as wire, AddressFamily, BgpUpdate, Context, Message, NlriDetail, Open,
};
use serde_json::{json, Value};
use std::{net::Ipv6Addr, sync::Arc, time::Duration};
use tempfile::{tempdir, TempDir};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};

const HOST: &str = "127.0.0.1";
const WAIT: Duration = Duration::from_secs(10);
const KEEPALIVE: &str = "ffffffffffffffffffffffffffffffff001304";

struct Speaker {
    bgp: Bgp,
    port: u16,
    id: u8,
    _dir: TempDir,
}
fn family(id: u8) -> AddressFamily {
    AddressFamily::from_app_id(id).unwrap()
}

impl Speaker {
    async fn start(id: u8, local: Value, confed: Value) -> Result<Self> {
        let dir = tempdir()?;
        let bgp = Bgp::new(dir.path(), Arc::new(|_, _| {}))?;
        let port = TcpListener::bind((HOST, 0)).await?.local_addr()?.port();
        let cfg = json!({"listenIp":HOST,"localAs":local,"routerId":"192.0.2.1","addressFamily":[id],"port":port,"confederation":confed});
        bgp.call("startBgp", vec![cfg]).await?;
        Ok(Self {
            bgp,
            port,
            id,
            _dir: dir,
        })
    }
    async fn call(&self, method: &str, input: Value) -> Result<Value> {
        self.bgp.call(method, vec![input]).await
    }
    async fn configure(&self, remote: u32, wide: bool) -> Result<()> {
        let caps = if wide { vec![1, 2, 65] } else { vec![1, 2] };
        self.call("configIpv4Peer",json!({"peerIp":HOST,"peerAs":remote,"openCap":caps,"holdTime":0,"passive":true,"addressFamily":[self.id]})).await?;
        Ok(())
    }
    async fn state(&self, expected: &str) -> Result<Value> {
        timeout(WAIT, async {
            loop {
                let peers = self.bgp.call("getPeerInfo", vec![]).await?;
                let peer = &peers[self.id.to_string()][0];
                if peer["peerState"] == expected {
                    return Ok(peer.clone());
                }
                sleep(Duration::from_millis(3)).await;
            }
        })
        .await?
    }
    async fn connect(&self) -> Result<(TcpStream, Open, u16)> {
        let mut socket = TcpStream::connect((HOST, self.port)).await?;
        let frame = read(&mut socket).await?;
        let my_as = u16::from_be_bytes(frame[wire::open_field::ASN].try_into()?);
        let Message::Open(open) = wire::decode_message(&frame, &Context::default())? else {
            anyhow::bail!("missing OPEN")
        };
        self.state("OpenSent").await?;
        Ok((socket, open, my_as))
    }
    async fn peer(&self, remote: u32) -> Result<TcpStream> {
        self.configure(remote, true).await?;
        let (mut socket, _, _) = self.connect().await?;
        let mut handshake = open_frame(self.id, remote, true)?;
        handshake.extend(hex::decode(KEEPALIVE)?);
        socket.write_all(&handshake).await?;
        assert_eq!(message(&mut socket).await?, Message::Keepalive);
        self.state("Established").await?;
        Ok(socket)
    }
    async fn local(id: u8) -> Result<(Self, TcpStream)> {
        let s = Self::start(id, json!(65000), Value::Null).await?;
        let mut peer = s.peer(65000).await?;
        assert_eq!(update(&mut peer).await?.eor, Some(family(id)));
        Ok((s, peer))
    }
    async fn barrier(&self, peer: &mut TcpStream) -> Result<()> {
        self.call(
            "sendRawPacket",
            json!({"peerIp":HOST,"packetHex":KEEPALIVE}),
        )
        .await?;
        assert_eq!(message(peer).await?, Message::Keepalive);
        Ok(())
    }
    async fn rows(&self, count: usize) -> Result<Vec<Value>> {
        let result = self
            .bgp
            .call(
                "getRoutes",
                vec![json!(self.id), json!(1), json!(count.max(1))],
            )
            .await?;
        assert_eq!(result["total"], count);
        let rows = result["list"].as_array().unwrap();
        assert_eq!(rows.len(), count);
        Ok(rows.clone())
    }
}
fn open_frame(id: u8, asn: u32, wide: bool) -> Result<Vec<u8>> {
    let open = Open {
        asn,
        router_id: "192.0.2.2".parse()?,
        four_octet_asns: wide,
        route_refresh: true,
        families: vec![family(id)],
        ..Default::default()
    };
    wire::encode_message(&Message::Open(open), &Context::default())
}
async fn read(peer: &mut TcpStream) -> Result<Vec<u8>> {
    timeout(WAIT, async {
        let mut buf = vec![0; wire::HEADER_LEN];
        peer.read_exact(&mut buf).await?;
        buf.resize(wire::frame_length(&buf)?, 0);
        peer.read_exact(&mut buf[wire::HEADER_LEN..]).await?;
        Ok(buf)
    })
    .await?
}
async fn message(peer: &mut TcpStream) -> Result<Message> {
    wire::decode_message(&read(peer).await?, &Context::default())
}
async fn update(peer: &mut TcpStream) -> Result<BgpUpdate> {
    let Message::Update(u) = message(peer).await? else {
        anyhow::bail!("missing UPDATE")
    };
    Ok(u)
}
#[tokio::test]
async fn interleaved_as_paths_pack_once_in_first_seen_order() -> Result<()> {
    let (speaker, mut peer) = Speaker::local(1).await?;
    // The extra unsorted run distinguishes numeric and textual key sorting from insertion order.
    for suffix in [[1, 2, 3, 4], [10, 1, 2, 11]] {
        let routes=suffix.iter().enumerate().map(|(i,n)|json!({"prefix":format!("10.0.0.{n}"),"mask":32,"asPath":if i==1{"64520"}else{"64512 64513"}})).collect::<Vec<_>>();
        speaker
            .call("generateIpv4Routes", json!({"routes":routes}))
            .await?;
        for (path, indices) in [(vec![64512, 64513], vec![0, 2, 3]), (vec![64520], vec![1])] {
            let u = update(&mut peer).await?;
            assert_eq!(u.attributes.as_path, path);
            assert_eq!(
                u.announced
                    .iter()
                    .map(|n| n.prefix.unwrap().0.to_string())
                    .collect::<Vec<_>>(),
                indices
                    .iter()
                    .map(|&i| format!("10.0.0.{}", suffix[i]))
                    .collect::<Vec<_>>()
            );
        }
        speaker.barrier(&mut peer).await?;
        speaker.call("deleteAllRoutesByFamily", json!(1)).await?;
        assert_eq!(update(&mut peer).await?.withdrawn.len(), 4);
    }
    speaker.bgp.shutdown().await;
    Ok(())
}

fn qp_keys(ns: &[wire::Nlri]) -> Vec<(String, u8, Option<u32>)> {
    ns.iter()
        .map(|n| {
            let Some(NlriDetail::Qp(q)) = n.detail() else {
                panic!("missing QP")
            };
            (q.ip.to_string(), q.mask, q.dqpn)
        })
        .collect()
}
#[tokio::test]
async fn adjacent_and_interleaved_bsids_pack_once() -> Result<()> {
    let (speaker, mut peer) = Speaker::local(8).await?;
    for (subnet, hops) in [(0, ["1", "1", "2"]), (1, ["a", "b", "a"])] {
        let routes=hops.iter().enumerate().map(|(i,h)|json!({"prefix":format!("10.0.{subnet}.{}",i+1),"mask":32,"dqpn":subnet*10+i+1,"nextHop":format!("2001:db8::{h}")})).collect::<Vec<_>>();
        speaker
            .call("generateIpv4QpRoutes", json!({"routes":routes}))
            .await?;
        let expected = if subnet == 0 {
            [("1", vec![1, 2]), ("2", vec![3])]
        } else {
            [("a", vec![11, 13]), ("b", vec![12])]
        };
        for (hop, ids) in expected {
            let u = update(&mut peer).await?;
            assert_eq!(
                u.attributes.next_hop.unwrap().to_string(),
                format!("2001:db8::{hop}")
            );
            assert_eq!(
                qp_keys(&u.announced)
                    .iter()
                    .map(|key| key.2.unwrap())
                    .collect::<Vec<_>>(),
                ids
            );
        }
        speaker.barrier(&mut peer).await?;
        speaker.call("deleteAllRoutesByFamily", json!(8)).await?;
        assert_eq!(update(&mut peer).await?.withdrawn.len(), 3);
    }
    speaker.bgp.shutdown().await;
    Ok(())
}

async fn check_asn(local: Value, legacy: u16, remote_as4: Option<u32>, wide: bool) -> Result<()> {
    let local_num = local.to_string().trim_matches('"').parse::<u32>()?;
    let remote = if wide {
        remote_as4.unwrap_or(legacy.into())
    } else {
        legacy.into()
    };
    let s = Speaker::start(1, local, Value::Null).await?;
    s.configure(remote, wide).await?;
    let (mut socket, open, my_as) = s.connect().await?;
    assert_eq!(my_as, u16::try_from(local_num).unwrap_or(wire::AS_TRANS));
    assert_eq!((open.asn, open.four_octet_asns), (local_num, wide));
    // Independent OPEN fixture with no multiprotocol capability.
    let mut buf = hex::decode("ffffffffffffffffffffffffffffffff001d010400000000c000020200")?;
    buf[wire::open_field::ASN].copy_from_slice(&legacy.to_be_bytes());
    if let Some(asn) = remote_as4 {
        buf[17] = 37;
        buf[28] = 8;
        buf.extend([2, 6, 65, 4]);
        buf.extend(asn.to_be_bytes());
    }
    socket.write_all(&buf).await?;
    assert_eq!(message(&mut socket).await?, Message::Keepalive);
    assert_eq!(
        s.state("OpenConfirm").await?["peerType"],
        if local_num == remote { 1 } else { 2 }
    );
    socket.write_all(&hex::decode(KEEPALIVE)?).await?;
    s.state("Established").await?;
    s.bgp.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn four_octet_as_handshake_matrix() -> Result<()> {
    for n in [
        65000u32, 65535, 65536, 70000, 2147483647, 2147483648, 4200000000, 4200000001, 4294967294,
    ] {
        for remote in [n, if n == u32::MAX - 1 { n - 1 } else { n + 1 }] {
            check_asn(
                json!(n),
                u16::try_from(remote).unwrap_or(wire::AS_TRANS),
                Some(remote),
                true,
            )
            .await?;
        }
    }
    check_asn(json!("4200000001"), 23456, Some(4200000001), true).await?;
    check_asn(json!("4294967294"), 23456, Some(4294967293), true).await?;
    for (my_as, remote, wide) in [
        (65000, Some(65001), true),
        (65001, Some(65000), true),
        (65000, None, true),
        (65001, None, true),
        (65000, None, false),
        (65001, None, false),
        (65000, Some(4200000001), false),
        (65001, Some(65000), false),
    ] {
        check_asn(json!(65000), my_as, remote, wide).await?;
    }
    Ok(())
}

fn confed(identifier: u32, peers: Value) -> Value {
    json!({"enabled":true,"identifier":identifier,"peers":peers})
}
async fn negotiate(
    s: &Speaker,
    remote: u32,
    wide: bool,
    override_as: Option<u16>,
    error: Option<(u8, Vec<u8>)>,
) -> Result<()> {
    let (mut socket, open, my_as) = s.connect().await?;
    let row = s.state("OpenSent").await?;
    assert_eq!(row["advertisedAs"], open.asn);
    assert_eq!(my_as, u16::try_from(open.asn).unwrap_or(wire::AS_TRANS));
    let mut frame = open_frame(s.id, remote, wide)?;
    if let Some(n) = override_as {
        frame[wire::open_field::ASN].copy_from_slice(&n.to_be_bytes())
    }
    frame.extend(hex::decode(KEEPALIVE)?);
    socket.write_all(&frame).await?;
    if let Some((subcode, data)) = error {
        assert_eq!(
            message(&mut socket).await?,
            Message::Notification {
                code: 2,
                subcode,
                data
            }
        );
        // The coalesced KEEPALIVE cannot revive the rejected socket.
        let mut trailing = vec![];
        let close = timeout(WAIT, socket.read_to_end(&mut trailing)).await?;
        if let Err(e) = close {
            assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset)
        }
        assert!(trailing.is_empty());
    } else {
        assert_eq!(message(&mut socket).await?, Message::Keepalive);
        let established = s.state("Established").await?;
        assert_eq!(established["peerType"], row["peerType"]);
        assert_eq!(update(&mut socket).await?.eor, Some(family(s.id)));
    }
    drop(socket);
    let idle = s.state("Idle").await?;
    assert_eq!(idle["localIp"], "N/A");
    for key in ["localAs", "advertisedAs", "peerType", "confederationId"] {
        assert_eq!(idle[key], row[key])
    }
    Ok(())
}

#[tokio::test]
async fn confed_as4_rejection_and_coalesced_keepalive() -> Result<()> {
    for (remote, wide) in [(65001, true), (65002, false), (4200000002, true)] {
        let s = Speaker::start(
            1,
            json!(65001),
            confed(
                65000,
                if remote == 65001 {
                    json!([])
                } else {
                    json!([remote])
                },
            ),
        )
        .await?;
        s.configure(remote, wide).await?;
        negotiate(&s, remote, wide, None, None).await?;
        s.bgp.shutdown().await;
    }
    let member = Speaker::start(1, json!(4200000001u32), confed(65000, json!([65002]))).await?;
    member.configure(65002, true).await?;
    negotiate(
        &member,
        65002,
        false,
        None,
        Some((7, vec![65, 4, 0xfa, 0x56, 0xea, 1])),
    )
    .await?;
    negotiate(&member, 65002, true, None, None).await?;
    member.bgp.shutdown().await;
    let external = Speaker::start(1, json!(65001), confed(4200000000, json!([65002]))).await?;
    external.configure(65100, true).await?;
    negotiate(&external, 65001, false, None, Some((2, vec![]))).await?;
    negotiate(&external, 4200000002, true, Some(65100), Some((2, vec![]))).await?;
    negotiate(&external, 65100, true, Some(65001), None).await?;
    negotiate(&external, 65100, false, None, None).await?;
    let idle = external.state("Idle").await?;
    assert_eq!(idle["localAs"], 65001);
    assert_eq!(idle["advertisedAs"], 4200000000u32);
    external.bgp.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn confed_validation_and_export_to_internal_member_external() -> Result<()> {
    for identifier in [
        json!(""),
        json!("0"),
        json!("65001"),
        json!(u32::MAX),
        json!(1.5),
        json!("1e5"),
        json!(true),
    ] {
        assert!(Speaker::start(
            1,
            json!(65001),
            json!({"enabled":true,"identifier":identifier,"peers":[65002]})
        )
        .await
        .is_err());
    }
    for members in [
        json!("65002"),
        json!([65001]),
        json!([65000]),
        json!(["65002", 65002]),
        json!(["-1"]),
        json!([false]),
        json!([u32::MAX]),
    ] {
        assert!(Speaker::start(1, json!(65001), confed(65000, members))
            .await
            .is_err());
    }
    let s = Speaker::start(1, json!(65001), confed(65000, json!([4200000001u32]))).await?;
    assert!(s
        .configure(65001, false)
        .await
        .unwrap_err()
        .to_string()
        .contains("AS4"));
    s.configure(65001, true).await?;
    s.configure(65100, false).await?;
    s.bgp.shutdown().await;
    for (id, method, prefix) in [
        (1, "generateIpv4Routes", "198.51.100.1/32"),
        (2, "generateIpv6Routes", "2001:db8:100::/64"),
    ] {
        for (remote, kind, advertised, segments) in [
            (65001, 3, 65001, vec![vec![2, 64512]]),
            (65002, 4, 65001, vec![vec![3, 65001], vec![2, 64512]]),
            (65100, 2, 65000, vec![vec![2, 65000, 64512]]),
        ] {
            let s = Speaker::start(id, json!("65001"), confed(65000, json!(["65002", "65003"])))
                .await?;
            let mut peer = s.peer(remote).await?;
            assert_eq!(update(&mut peer).await?.eor, Some(family(id)));
            let row = s.state("Established").await?;
            assert_eq!(row["advertisedAs"], advertised);
            assert_eq!(row["peerType"], kind);
            assert!(s
                .configure(65000, true)
                .await
                .unwrap_err()
                .to_string()
                .contains("联盟 ID"));
            s.state("Established").await?;
            let config = json!({"prefix":prefix,"nlriEncoding":"auto","nlriRules":if id==1{json!([])}else{json!([{"type":"mpNextHop","value":"2001:db8::1"}])},"attributeRules":[{"type":"origin","value":0},{"type":"asPath","value":"64512"},{"type":"localPref","value":130},{"type":"med","value":42}]});
            s.call(method, config).await?;
            let attrs = update(&mut peer).await?.attributes;
            let path = attrs
                .segments
                .iter()
                .map(|s| {
                    std::iter::once(u32::from(s.kind))
                        .chain(s.asns.iter().copied())
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            assert_eq!(path, segments);
            assert_eq!(attrs.local_pref, (kind != 2).then_some(130));
            assert_eq!(attrs.med, Some(42));
            let stored = s.rows(1).await?;
            assert_eq!(stored[0]["asPath"], "64512");
            assert_eq!(stored[0]["localPref"], 130);
            s.bgp.shutdown().await;
        }
    }
    Ok(())
}

#[tokio::test]
async fn sr_policy_segment_validation_and_exact_tunnel_bytes() -> Result<()> {
    let (s, mut peer) = Speaker::local(19).await?;
    let route = json!({"distinguisher":1,"color":1,"endpoint":"192.0.2.1","segmentType":"mpls","bindingSid":"1048575","segments":["0",16000,"1048575"]});
    let method = "generateIpv4SrPolicyRoutes";
    s.call(method, route.clone()).await?;
    let u = update(&mut peer).await?;
    let attr = u
        .attributes
        .unknown
        .iter()
        .find(|a| a.code == wire::attr::TUNNEL_ENCAP)
        .unwrap();
    assert_eq!(attr.flags, 0xc0);
    assert_eq!(
        hex::encode(&attr.value),
        "000f00240d060000fffff0008000190001060000000000ff0106000003e800ff01060000fffff0ff"
    );
    let tunnel = attr.tunnel_encapsulation().unwrap();
    assert!(tunnel.valid);
    let list = &tunnel.tlvs[0].sub_tlvs;
    assert_eq!(list[0].name, "Binding SID");
    assert_eq!(json!(list[0].value), 1048575);
    assert_eq!(
        list[1]
            .sub_tlvs
            .iter()
            .map(|s| json!([s.kind, s.value]))
            .collect::<Vec<_>>(),
        [json!([1, 0]), json!([1, 16000]), json!([1, 1048575])]
    );
    for invalid in [json!(-1), json!(15), json!(1048576), json!(3.5)] {
        let mut c = route.clone();
        c["bindingSid"] = invalid;
        assert!(s
            .call(method, c)
            .await
            .unwrap_err()
            .to_string()
            .contains("bindingSid"));
    }
    for (ty, segments, field) in [
        (None, json!([16000, -1]), "segments.1"),
        (None, json!([16000, "1048576"]), "segments.1"),
        (None, json!([16000, 1.5]), "segments.1"),
        (None, json!([16000, "2001:db8::1"]), "segments.1"),
        (None, json!(["2001:db8::1", 16000]), "segments.1"),
        (Some("srv6"), json!([16]), "segments.0"),
        (Some("mpls"), json!(["2001:db8::1"]), "segments.0"),
        (Some("unknown"), json!([16]), "segmentType"),
    ] {
        let mut c = route.clone();
        if let Some(t) = ty {
            c["segmentType"] = json!(t)
        } else {
            c.as_object_mut().unwrap().remove("segmentType");
        }
        c["segments"] = segments;
        assert!(s
            .call(method, c)
            .await
            .unwrap_err()
            .to_string()
            .contains(field));
    }
    s.barrier(&mut peer).await?;
    let c = json!({"distinguisher":1,"color":1,"endpoint":"192.0.2.1","segments":[16],"bindingSid":"2001:db8::2"});
    assert_eq!(s.call(method, c).await?["updated"], 1);
    let rows = s.rows(1).await?;
    assert_eq!(rows[0]["bindingSid"], "2001:db8::2");
    assert_eq!(rows[0]["segments"], json!([16]));
    s.bgp.shutdown().await;
    Ok(())
}

const QP6: &str = "generateIpv6QpRoutes";
fn range_config() -> Value {
    json!({"addressFamily":9,"prefix":"fedc:ba98:7654:3210:fedc:ba98:7654:3210","mask":128,"count":3,
        "ipGenerationMode":"rangeIncrement","ipRangeStartBit":"112","ipStep":1,
        "attributeRules":[{"type":"med","value":42}],
        "nlriRules":[{"type":"dqpn","mode":"fixed","value":1},{"type":"bsid","mode":"fixed","value":"2001:db8::1"}],
        "groupId":"range"})
}
fn patched(c: &Value, changes: Value) -> Value {
    let mut input = c.clone();
    input
        .as_object_mut()
        .unwrap()
        .extend(changes.as_object().unwrap().clone());
    input
}

#[tokio::test]
async fn qp_range_windows_and_validation() -> Result<()> {
    let s = Speaker::start(9, json!(65000), Value::Null).await?;
    let config = range_config();
    let start = u128::from(config["prefix"].as_str().unwrap().parse::<Ipv6Addr>()?);
    for bit in [64u32, 80, 92, 96, 112] {
        let c = patched(
            &config,
            json!({"ipRangeStartBit":bit.to_string(),"ipStep":2}),
        );
        s.call(QP6, c.clone()).await?;
        for (i, row) in s.rows(3).await?.iter().enumerate() {
            let actual = u128::from(row["ip"].as_str().unwrap().parse::<Ipv6Addr>()?);
            assert_eq!(actual, start + 2 * i as u128);
            assert_eq!(actual >> (128 - bit), start >> (128 - bit));
            assert_eq!(row["dqpn"], 1);
            assert_eq!(row["mask"], 128);
            assert_eq!(row["med"], 42);
            assert_eq!(row["mpNextHop"], "2001:db8::1");
        }
        let end = start | (u128::MAX >> bit);
        let base = Ipv6Addr::from(end - 2).to_string();
        let last = Ipv6Addr::from(end).to_string();
        let near = patched(&c, json!({"prefix":base,"count":2}));
        s.call(QP6, near.clone()).await?;
        let rows = s.rows(2).await?;
        assert_eq!(rows[0]["ip"], base);
        assert_eq!(rows[1]["ip"], last);
        let err = s
            .call(QP6, patched(&near, json!({"count":3})))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("最多生成2条"));
        assert_eq!(s.rows(2).await?, rows);
        s.call(QP6, patched(&near, json!({"prefix":last,"count":1})))
            .await?;
        assert_eq!(s.rows(1).await?[0]["ip"], last);
        assert!(s
            .call(QP6, patched(&near, json!({"prefix":last,"count":2})))
            .await
            .is_err());
    }
    for mode in ["ip", "dqpn", "ip_dqpn"] {
        let c = patched(
            &config,
            json!({"routeGrowthMode":mode,"nlriRules":[{"type":"dqpn","mode":"increment","start":11,"step":2}]}),
        );
        s.call(QP6, c).await?;
        for (i, row) in s.rows(3).await?.iter().enumerate() {
            assert_eq!(row["dqpn"], 11 + i * 2);
            assert_eq!(row["ip"], Ipv6Addr::from(start + i as u128).to_string());
        }
    }
    s.call(QP6, config.clone()).await?;
    let original = s.rows(3).await?;
    let mut default_step = config.clone();
    default_step.as_object_mut().unwrap().remove("ipStep");
    s.call(QP6, default_step).await?;
    assert_eq!(s.rows(3).await?, original);
    for bad in [
        json!({"ipRangeStartBit":null}),
        json!({"ipRangeStartBit":""}),
        json!({"ipRangeStartBit":"91"}),
        json!({"ipRangeStartBit":"92.5"}),
        json!({"ipRangeStartBit":"128"}),
        json!({"ipStep":0}),
        json!({"ipStep":-1}),
        json!({"ipStep":1.5}),
        json!({"ipStep":9007199254740992u64}),
        json!({"mask":112}),
        json!({"prefix":"192.0.2.1"}),
        json!({"prefix":"bad-ip"}),
        json!({"attributeRules":null,"nlriRules":null}),
    ] {
        assert!(
            s.call(QP6, patched(&config, bad.clone())).await.is_err(),
            "{bad}"
        );
    }
    let mut legacy = config.clone();
    legacy.as_object_mut().unwrap().remove("attributeRules");
    legacy.as_object_mut().unwrap().remove("nlriRules");
    assert!(s
        .call(QP6, legacy.clone())
        .await
        .unwrap_err()
        .to_string()
        .contains("树属性和NLRI规则"));
    for mode in ["random", "unsupported"] {
        for source in [&config, &legacy] {
            let invalid = patched(source, json!({"ipGenerationMode":mode}));
            assert!(s
                .call(QP6, invalid)
                .await
                .unwrap_err()
                .to_string()
                .contains("IP生成方式不支持"));
        }
    }
    let snapshot = json!([{"ip":"2001:db8::1234","mask":128,"dqpn":100}]);
    let restored = json!({"groupId":"range","ipGenerationMode":"rangeIncrement","prefix":"bad-draft","routes":snapshot});
    s.call(QP6, restored).await?;
    let row = &s.rows(1).await?[0];
    assert_eq!(row["ip"], "2001:db8::1234");
    assert_eq!(row["mask"], 128);
    assert_eq!(row["dqpn"], 100);
    s.bgp.shutdown().await;
    let v4 = Speaker::start(8, json!(65000), Value::Null).await?;
    let err = v4
        .call(
            "generateIpv4QpRoutes",
            patched(
                &config,
                json!({"addressFamily":8,"prefix":"192.0.2.1","mask":32}),
            ),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("仅支持IPv6"));
    v4.bgp.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn qp_range_snapshot_reopen_and_withdraw() -> Result<()> {
    let (s, mut peer) = Speaker::local(9).await?;
    let c = patched(&range_config(), json!({"prefix":"2001:db8::1234:fffd"}));
    s.call(QP6, c.clone()).await?;
    let rows = s.rows(3).await?;
    let keys = (0xfffd..=0xffff)
        .map(|v| (format!("2001:db8::1234:{v:x}"), 128, Some(1)))
        .collect::<Vec<_>>();
    assert_eq!(qp_keys(&update(&mut peer).await?.announced), keys);
    for (row, (ip, mask, dqpn)) in rows.iter().zip(&keys) {
        assert_eq!(&row["ip"], ip);
        assert_eq!(row["mask"], *mask);
        assert_eq!(row["dqpn"], dqpn.unwrap());
    }
    for invalid in [
        json!({"count":4}),
        json!({"prefix":"2001:db8::1234:ffff","count":2}),
        json!({"ipStep":2}),
        json!({"ipRangeStartBit":"91"}),
        json!({"ipGenerationMode":"random"}),
        json!({"ipGenerationMode":"unsupported"}),
        json!({"mask":127}),
        json!({"prefix":"bad-prefix"}),
    ] {
        assert!(s.call(QP6, patched(&c, invalid)).await.is_err());
        assert_eq!(s.rows(3).await?, rows);
    }
    assert!(s
        .call("deleteIpv6QpRoutes", c)
        .await
        .unwrap_err()
        .to_string()
        .contains("快照或路由组"));
    s.barrier(&mut peer).await?;
    s.bgp.shutdown().await;
    drop(peer);
    s.call("startBgp",json!({"listenIp":HOST,"port":s.port,"addressFamily":[9],"localAs":65000,"routerId":"192.0.2.1"})).await?;
    let mut peer = s.peer(65000).await?;
    assert_eq!(qp_keys(&update(&mut peer).await?.announced), keys);
    assert_eq!(update(&mut peer).await?.eor, Some(family(9)));
    assert_eq!(s.rows(3).await?, rows);
    let result=s.call("withdrawRouteGroup",json!({"groupId":"range","prefix":"invalid-edited-template","ipRangeStartBit":"64","count":1})).await?;
    assert_eq!(result["deleted"], 3);
    assert_eq!(qp_keys(&update(&mut peer).await?.withdrawn), keys);
    s.rows(0).await?;
    s.bgp.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn qp_entire_sixteen_bit_window() -> Result<()> {
    let s = Speaker::start(9, json!(65000), Value::Null).await?;
    let c = patched(
        &range_config(),
        json!({"prefix":"2001:db8::1234:0","count":65536}),
    );
    assert_eq!(s.call(QP6, c.clone()).await?["added"], 65536);
    assert!(s
        .call(QP6, patched(&c, json!({"count":65537})))
        .await
        .is_err());
    let base = u128::from("2001:db8::1234:0".parse::<Ipv6Addr>()?);
    let mut index = 0u128;
    for page in 1..=16 {
        let rows = s
            .bgp
            .call("getRoutes", vec![json!(9), json!(page), json!(4096)])
            .await?;
        assert_eq!(rows["total"], 65536);
        for row in rows["list"].as_array().unwrap() {
            assert_eq!(row["ip"], Ipv6Addr::from(base + index).to_string());
            assert_eq!(row["mask"], 128);
            assert_eq!(row["dqpn"], 1);
            index += 1;
        }
    }
    assert_eq!(index, 65536);
    s.bgp.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn legacy_qp_generation_and_identity_delete() -> Result<()> {
    for (id, mode, base, step, start, dqpn_step, bsid, continuous, count) in [
        (8, "ip", "10.0.0.1", 2, 7, 9, "2001:db8::7", false, 3),
        (8, "dqpn", "10.0.0.99", 9, 10, 2, "2001:db8::9", false, 3),
        (8, "ip_dqpn", "10.0.0.1", 2, 100, 1, "2001:db8::1", true, 3),
        (9, "ip", "2001:db8::1", 2, 77, 1, "2001:db8::77", false, 2),
    ] {
        let s = Speaker::start(id, json!(65000), Value::Null).await?;
        let mask = if id == 8 { 32 } else { 128 };
        let input = json!({"prefix":base,"mask":mask,"count":count,"ipStep":step,"routeGrowthMode":mode,
            "startDqpn":start,"dqpnStep":dqpn_step,"bsidMode":if continuous{"continuous"}else{"fixed"},"bsid":bsid,"bsidStep":1,"customAttr":""});
        let method = if id == 8 { "generateIpv4QpRoutes" } else { QP6 };
        assert_eq!(s.call(method, input.clone()).await?["added"], count);
        for (i, row) in s.rows(count).await?.iter().enumerate() {
            let ip = if mode == "dqpn" {
                base.into()
            } else if id == 8 {
                format!("10.0.0.{}", 1 + i * step)
            } else {
                format!("2001:db8::{}", 1 + i * step)
            };
            let dqpn = if mode == "ip" {
                start
            } else {
                start + i * dqpn_step
            };
            let hop = if continuous {
                format!("2001:db8::{}", i + 1)
            } else {
                bsid.into()
            };
            assert_eq!(row["ip"], ip);
            assert_eq!(row["mask"], mask);
            assert_eq!(row["dqpn"], dqpn);
            assert_eq!(row["nextHop"], hop);
            for key in [
                "bsid",
                "attrId",
                "rd",
                "routeType",
                "originatingRouterIp",
                "sourceIp",
                "groupIp",
                "sourceAs",
            ] {
                assert!(row.get(key).is_none(), "{key}: {row}")
            }
            let detail = s
                .bgp
                .call(
                    "getRouteDetail",
                    vec![json!(id), json!({"ip":ip,"mask":mask,"dqpn":dqpn})],
                )
                .await?;
            let db = rusqlite::Connection::open(s._dir.path().join("bgp/routes-v2.sqlite"))?;
            let expected_id: i64 = db.query_row(
                &format!("SELECT attr FROM routes_{id} WHERE id=?"),
                [row["routeKey"].as_str().unwrap()],
                |r| r.get(0),
            )?;
            let mut expected = row.clone();
            expected["attrId"] = json!(expected_id.to_string());
            expected["attrRefCount"] = json!(if continuous { 1 } else { count });
            assert_eq!(detail, expected);
        }
        if continuous {
            assert_eq!(
                s.call("deleteIpv4QpRoutes", patched(&input, json!({"bsid":""})))
                    .await?["deleted"],
                count
            );
            s.rows(0).await?;
        }
        s.bgp.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn hold_expiry_sends_notification_then_closes_socket() -> Result<()> {
    let s = Speaker::start(1, json!(65000), Value::Null).await?;
    s.call("configIpv4Peer",json!({"peerIp":HOST,"peerAs":65000,"openCap":[1,2,65],"holdTime":3,"passive":true,"addressFamily":[1]})).await?;
    let (mut peer, _, _) = s.connect().await?;
    let mut buf = open_frame(1, 65000, true)?;
    buf[wire::open_field::HOLD_TIME].copy_from_slice(&3u16.to_be_bytes());
    buf.extend(hex::decode(KEEPALIVE)?);
    peer.write_all(&buf).await?;
    assert_eq!(message(&mut peer).await?, Message::Keepalive);
    assert_eq!(update(&mut peer).await?.eor, Some(family(1)));
    timeout(WAIT, async {
        loop {
            let received = message(&mut peer).await?;
            if received != Message::Keepalive {
                assert_eq!(
                    received,
                    Message::Notification {
                        code: 4,
                        subcode: 0,
                        data: vec![]
                    }
                );
                break;
            }
        }
        assert_eq!(peer.read(&mut [0]).await?, 0);
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    s.state("Idle").await?;
    Ok(())
}

#[tokio::test]
async fn route_info_fields_by_family() -> Result<()> {
    for (id, method, config, required, absent) in [
        (
            1,
            "generateIpv4Routes",
            json!({"prefix":"192.0.2.0","mask":24,"nextHop":"192.0.2.254","asPath":"65000 65001"}),
            &[
                "addressFamily",
                "ip",
                "mask",
                "rd",
                "pathId",
                "nextHop",
                "asPath",
            ][..],
            &[
                "routeType",
                "originatingRouterIp",
                "sourceIp",
                "groupIp",
                "sourceAs",
                "dqpn",
                "bsid",
                "attrId",
            ][..],
        ),
        (
            8,
            "generateIpv4QpRoutes",
            json!({"prefix":"10.0.0.1","mask":32,"dqpn":7,"nextHop":"2001:db8::7"}),
            &["addressFamily", "ip", "mask", "nextHop", "dqpn"],
            &[
                "routeType",
                "rd",
                "originatingRouterIp",
                "sourceIp",
                "groupIp",
                "sourceAs",
                "bsid",
                "attrId",
            ],
        ),
        (
            6,
            "generateIpv4MvpnRoutes",
            json!({"routeType":3,"rd":"65000:1","sourceIp":"192.0.2.1","groupIp":"239.1.1.1","originatingRouterIp":"192.0.2.254","rt":"65000:100"}),
            &[
                "addressFamily",
                "routeType",
                "rd",
                "originatingRouterIp",
                "sourceIp",
                "groupIp",
                "sourceAs",
                "rt",
            ],
            &["ip", "mask", "dqpn", "bsid", "attrId"],
        ),
    ] {
        let speaker = Speaker::start(id, json!(65000), Value::Null).await?;
        speaker.call(method, config).await?;
        let route = &speaker.rows(1).await?[0];
        for key in required {
            assert!(route.get(key).is_some(), "missing {key} in {route}")
        }
        for key in absent {
            assert!(route.get(key).is_none(), "unexpected {key} in {route}")
        }
        if id == 1 {
            assert_eq!(route["rd"], "0:0");
            assert_eq!(route["pathId"], 0);
        }
    }
    Ok(())
}

#[tokio::test]
async fn explicit_zero_mrt_limit_never_mutates_rib() -> Result<()> {
    let s = Speaker::start(1, json!(65000), Value::Null).await?;
    let file = json!("builtin:test_routes_100.mrt");
    let import = |limit| {
        s.bgp.call(
            "importRouteViewsData",
            vec![file.clone(), json!(limit), json!(1)],
        )
    };
    for n in [0, 5] {
        let before = s.rows(n).await?;
        let error = import(0).await.unwrap_err();
        assert!(error.to_string().contains("没有可导入的 IPv4 路由"));
        assert_eq!(s.rows(n).await?, before);
        if n == 0 {
            assert_eq!(import(5).await?["imported"], 5);
        }
    }
    s.bgp.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn qp_dictionary_changes_follow_real_groups() -> Result<()> {
    let s = Speaker::start(8, json!(65000), Value::Null).await?;
    let write = |group: &str, prefix: &str, hop: &str| {
        s.call(
            "generateIpv4QpRoutes",
            json!({"groupId":group,"prefix":prefix,"mask":32,"dqpn":7,"nextHop":hop}),
        )
    };
    let lookup = |ip: &str| {
        s.bgp.call(
            "getRouteDetail",
            vec![json!(8), json!({"ip":ip,"mask":32,"dqpn":7})],
        )
    };
    let a = "10.0.0.1";
    let b = "10.0.0.2";
    let common = "2001:db8::7";
    write("one", a, common).await?;
    write("two", b, common).await?;
    let first = lookup(a).await?;
    assert_eq!(first["attrRefCount"], 2);
    assert_eq!(first["attrId"], lookup(b).await?["attrId"]);
    write("two", b, "2001:db8::9").await?;
    assert_eq!(lookup(a).await?["attrRefCount"], 1);
    assert_ne!(first["attrId"], lookup(b).await?["attrId"]);
    write("two", b, common).await?;
    assert_eq!(lookup(a).await?, first);
    s.call("withdrawRouteGroup", json!({"groupId":"two"}))
        .await?;
    let last = lookup(a).await?;
    assert_eq!(last["attrId"], first["attrId"]);
    assert_eq!(last["attrRefCount"], 1);
    s.bgp.shutdown().await;
    s.call("startBgp",json!({"listenIp":HOST,"port":s.port,"addressFamily":[8],"localAs":65000,"routerId":"192.0.2.1"})).await?;
    assert_eq!(lookup(a).await?, last);
    assert!(lookup(b).await.is_err());
    s.bgp.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn confed_ipv6_update_budget_is_checked_before_replacement() -> Result<()> {
    let s = Speaker::start(2, json!(65001), confed(65000, json!([4200000001u32]))).await?;
    let mut peer = s.peer(4200000001).await?;
    assert_eq!(update(&mut peer).await?.eor, Some(family(2)));
    let route = |n| json!({"groupId":"budget","ip":"2001:db8::","mask":64,"mpNextHop":"2001:db8::1","asPath":vec!["64512";n].join(" ")});
    s.call("generateIpv6Routes", route(1000)).await?;
    let packet = read(&mut peer).await?;
    assert!(packet.len() <= 4096);
    let Message::Update(u) = wire::decode_message(&packet, &Context::default())? else {
        anyhow::bail!("expected UPDATE")
    };
    assert_eq!(u.attributes.as_path.len(), 1001);
    assert_eq!(
        u.attributes.segments[0].kind,
        wire::segment::CONFED_SEQUENCE
    );
    assert_eq!(u.attributes.next_hop, Some("2001:db8::1".parse()?));
    let rows = s.rows(1).await?;
    let error = s.call("generateIpv6Routes", route(1001)).await.unwrap_err();
    assert!(error.to_string().contains("4096"));
    assert_eq!(s.rows(1).await?, rows);
    s.barrier(&mut peer).await?;
    s.bgp.shutdown().await;
    Ok(())
}
