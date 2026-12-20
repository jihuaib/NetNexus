use super::*;

fn family(id: u8) -> AddressFamily {
    AddressFamily::from_app_id(id).unwrap()
}

async fn configure(bgp: &Bgp, ids: &[u8], remote: u32, hold: u16) -> Result<()> {
    bgp.call("configIpv4Peer",vec![json!({"peerIp":LOOPBACK,"peerAs":remote,"holdTime":hold,"passive":true,"addressFamily":ids})]).await?;
    Ok(())
}
async fn state(bgp: &Bgp, id: u8, want: &str) -> Result<Value> {
    timeout(WAIT, async {
        loop {
            let peers = bgp.call("getPeerInfo", vec![]).await?;
            let row = &peers[id.to_string()][0];
            if row["peerState"] == want {
                return Ok(row.clone());
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await?
}
async fn read(s: &mut TcpStream) -> Result<Message> {
    timeout(WAIT, async {
        let mut frame = vec![0; wire::HEADER_LEN];
        s.read_exact(&mut frame).await?;
        frame.resize(wire::frame_length(&frame)?, 0);
        s.read_exact(&mut frame[wire::HEADER_LEN..]).await?;
        decode_message(&frame, &Context::default())
    })
    .await?
}
async fn update(s: &mut TcpStream) -> Result<BgpUpdate> {
    let Message::Update(u) = read(s).await? else {
        anyhow::bail!("missing UPDATE")
    };
    Ok(u)
}
async fn handshake(
    port: u16,
    remote: u32,
    hold_time: u16,
    four_octet_asns: bool,
) -> Result<(TcpStream, Open)> {
    let mut s = TcpStream::connect((LOOPBACK, port)).await?;
    let Message::Open(open) = read(&mut s).await? else {
        anyhow::bail!("missing OPEN")
    };
    let response = Open {
        asn: remote,
        hold_time,
        router_id: "198.51.100.2".parse()?,
        four_octet_asns,
        route_refresh: true,
        families: open.families.clone(),
        ..Default::default()
    };
    let ctx = Context::default();
    let mut bytes = encode_message(&Message::Open(response), &ctx)?;
    bytes.extend(encode_message(&Message::Keepalive, &ctx)?);
    s.write_all(&bytes).await?;
    Ok((s, open))
}
async fn establish(port: u16, remote: u32, hold: u16, as4: bool) -> Result<(TcpStream, Open)> {
    let (mut s, open) = handshake(port, remote, hold, as4).await?;
    assert_eq!(read(&mut s).await?, Message::Keepalive);
    for f in &open.families {
        assert_eq!(update(&mut s).await?.eor, Some(*f));
    }
    Ok((s, open))
}
async fn peer(bgp: &Bgp, ids: &[u8]) -> Result<(TcpStream, Open)> {
    let port = start(bgp, ids, json!({})).await?;
    configure(bgp, ids, 65002, 0).await?;
    establish(port, 65002, 0, true).await
}

#[tokio::test]
async fn bgp_confederation_open() -> Result<()> {
    for (remote, advertised, kind) in [(65001, 65001, 3), (65002, 65001, 4), (65100, 4200000001, 2)]
    {
        let dir = tempdir()?;
        let bgp = service(dir.path())?;
        let port = start(
            &bgp,
            &[1],
            json!({"confederation":{"enabled":true,"identifier":4200000001u32,"peers":[65002]}}),
        )
        .await?;
        configure(&bgp, &[1], remote, 0).await?;
        let (mut s, open) = handshake(port, remote + 1, 0, true).await?;
        assert_eq!(open.asn, advertised);
        assert_eq!(
            read(&mut s).await?,
            Message::Notification {
                code: 2,
                subcode: 2,
                data: vec![]
            }
        );
        state(&bgp, 1, "Idle").await?;
        for _ in 0..2 {
            let (s, open) = establish(port, remote, 0, true).await?;
            assert_eq!(open.asn, advertised);
            let row = state(&bgp, 1, "Established").await?;
            assert_eq!(row["peerType"], kind);
            assert_eq!(row["advertisedAs"], advertised);
            drop(s);
            state(&bgp, 1, "Idle").await?;
        }
        bgp.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn bgp_session_disconnect_lifecycle() -> Result<()> {
    let dir = tempdir()?;
    let bgp = service(dir.path())?;
    let port = start(&bgp, &[1], json!({})).await?;
    configure(&bgp, &[1], 65002, 90).await?;
    for _ in 0..2 {
        let (mut s, _) = establish(port, 65002, 60, true).await?;
        let row = state(&bgp, 1, "Established").await?;
        assert_eq!(row["holdTime"], 60);
        s.write_all(&[0xff; 12]).await?;
        drop(s);
        let row = state(&bgp, 1, "Idle").await?;
        assert_eq!(row["localIp"], "N/A");
        assert_eq!(row["holdTime"], 90);
    }
    bgp.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn bgp_hold_timer() -> Result<()> {
    let dir = tempdir()?;
    let bgp = service(dir.path())?;
    let port = start(&bgp, &[1], json!({})).await?;
    for invalid in [1, 2] {
        assert!(configure(&bgp, &[1], 65002, invalid).await.is_err())
    }
    configure(&bgp, &[1], 65002, 90).await?;
    let (mut s, _) = establish(port, 65002, 3, true).await?;
    assert_eq!(state(&bgp, 1, "Established").await?["holdTime"], 3);
    sleep(Duration::from_millis(1800)).await;
    s.write_all(&encode_message(&Message::Keepalive, &Context::default())?)
        .await?;
    sleep(Duration::from_millis(1700)).await;
    assert_eq!(
        bgp.call("getPeerInfo", vec![]).await?["1"][0]["peerState"],
        "Established"
    );
    let row = state(&bgp, 1, "Idle").await?;
    assert!(row["lastError"].as_str().unwrap().contains("超时"));
    let (_s, _) = establish(port, 65002, 0, true).await?;
    assert_eq!(state(&bgp, 1, "Established").await?["holdTime"], 0);
    bgp.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn bgp_raw_packet() -> Result<()> {
    let dir = tempdir()?;
    let bgp = service(dir.path())?;
    let port = start(&bgp, &[1, 2], json!({})).await?;
    configure(&bgp, &[1, 2], 65002, 0).await?;
    let raw = |packet: &str| {
        bgp.call(
            "sendRawPacket",
            vec![json!({"peerIp":LOOPBACK,"packetHex":packet})],
        )
    };
    let keepalive = "ffffffffffffffffffffffffffffffff001304";
    assert!(raw(keepalive).await.is_err());
    let (mut s, _) = establish(port, 65002, 0, false).await?;
    for bad in [
        "",
        "gg",
        "aa",
        "f",
        "0x00",
        "ffffffffffffffffffffffffffffffff001304fe",
        "ffffffffffffffffffffffffffffffff001304ffffffffffffffffffffffffffffffff001205",
    ] {
        assert!(raw(bad).await.is_err(), "{bad}");
    }
    assert!(raw(&keepalive.repeat(65)).await.is_err());
    let attrs = "400101004002040201fde9400304c0000201f0fe000500ff7e8099";
    let bytes = hex::decode(format!(
        "ffffffffffffffffffffffffffffffff0036020000001b{attrs}18cb0071{keepalive}"
    ))?;
    let packet = bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" \t\r\n");
    assert_eq!(
        raw(&packet).await?,
        json!({"packetCount":2,"byteLength":bytes.len()})
    );
    let mut actual = vec![0; bytes.len()];
    timeout(WAIT, s.read_exact(&mut actual)).await??;
    assert_eq!(actual, bytes);
    bgp.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn bgp_confederation_update() -> Result<()> {
    for (remote, path, kind) in [
        (65001, vec![100, 200], 2),
        (65002, vec![65001, 100, 200], 3),
        (65100, vec![65000, 100, 200], 2),
    ] {
        let dir = tempdir()?;
        let bgp = service(dir.path())?;
        let port = start(
            &bgp,
            &[1],
            json!({"confederation":{"enabled":true,"identifier":65000,"peers":[65002]}}),
        )
        .await?;
        configure(&bgp, &[1], remote, 0).await?;
        let (mut s, _) = establish(port, remote, 0, true).await?;
        let c = json!({"prefix":"192.0.2.0","mask":24,"asPath":"100 200","localPref":333,"med":42});
        bgp.call("generateIpv4Routes", vec![c.clone()]).await?;
        let attrs = update(&mut s).await?.attributes;
        assert_eq!(attrs.as_path, path);
        assert_eq!(attrs.segments[0].kind, kind);
        assert_eq!(attrs.med, Some(42));
        if remote != 65100 {
            assert_eq!(attrs.local_pref, Some(333));
        }
        let stored = bgp.call("getRouteDetail", vec![json!(1), c]).await?;
        assert_eq!(stored["asPath"], "100 200");
        assert_eq!(stored["localPref"], 333);
        bgp.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn bgp_ebgp_local_as() -> Result<()> {
    let dir = tempdir()?;
    let bgp = service(dir.path())?;
    let (mut s, _) = peer(&bgp, &[1]).await?;
    for (index, prepend) in [true, false].into_iter().enumerate() {
        let cfg = json!({"prefix":format!("192.0.2.{index}"),"mask":32,"asPath":"65010 4200000000","prependLocalAs":prepend});
        bgp.call("generateIpv4Routes", vec![cfg.clone()]).await?;
        let u = update(&mut s).await?;
        let mut expected = vec![65010, 4200000000];
        if prepend {
            expected.insert(0, 65001)
        }
        assert_eq!(u.attributes.as_path, expected);
        assert_eq!(
            bgp.call("getRouteDetail", vec![json!(1), cfg]).await?["asPath"],
            "65010 4200000000"
        );
    }
    bgp.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn bgp_as_path_grouping() -> Result<()> {
    let dir = tempdir()?;
    let bgp = service(dir.path())?;
    let (mut s, _) = peer(&bgp, &[1]).await?;
    let routes=(1..=4).map(|i|json!({"prefix":format!("10.0.0.{i}"),"asPath":if i==2{"64520"}else{"64512 64513"}})).collect::<Vec<_>>();
    bgp.call(
        "generateIpv4Routes",
        vec![json!({"prependLocalAs":false,"routes":routes})],
    )
    .await?;
    let mut first = vec![];
    let mut second = vec![];
    while first.len() + second.len() < 4 {
        let u = update(&mut s).await?;
        assert!(!u.announced.is_empty());
        let list = match &u.attributes.as_path[..] {
            [64512, 64513] => &mut first,
            [64520] => &mut second,
            path => panic!("unexpected path {path:?}"),
        };
        list.extend(u.announced.iter().map(|n| n.prefix.unwrap().0.to_string()));
    }
    assert_eq!(first, ["10.0.0.1", "10.0.0.3", "10.0.0.4"]);
    assert_eq!(second, ["10.0.0.2"]);
    bgp.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn bgp_qp_bsid_grouping() -> Result<()> {
    let dir = tempdir()?;
    let bgp = service(dir.path())?;
    let (mut s, _) = peer(&bgp, &[8]).await?;
    for (base, hops) in [(0, ["1", "1", "2"]), (10, ["a", "b", "a"])] {
        let routes=hops.iter().enumerate().map(|(i,hop)|json!({"prefix":format!("10.0.{}.{}",base/10,i+1),"dqpn":base+i+1,"nextHop":format!("2001:db8::{hop}")})).collect::<Vec<_>>();
        bgp.call("generateIpv4QpRoutes", vec![json!({"routes":routes})])
            .await?;
        let mut ids = vec![];
        let mut packets = 0;
        while ids.len() < 3 {
            let u = update(&mut s).await?;
            packets += 1;
            assert!(!u.announced.is_empty());
            for n in &u.announced {
                let Some(wire::NlriDetail::Qp(q)) = n.detail() else {
                    panic!("invalid QP")
                };
                let id = q.dqpn.unwrap() as usize;
                assert_eq!(
                    u.attributes.next_hop.unwrap().to_string(),
                    format!("2001:db8::{}", hops[id - base - 1])
                );
                ids.push(id);
            }
        }
        ids.sort_unstable();
        assert_eq!(ids, [base + 1, base + 2, base + 3]);
        if base == 0 {
            assert_eq!(packets, 2)
        }
    }
    bgp.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn bgp_route_runtime_cache() -> Result<()> {
    let dir = tempdir()?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let bgp = Bgp::new(
        dir.path(),
        Arc::new(move |name, event| {
            if name == "bgp:runtimeChanged" {
                tx.send(event).unwrap();
            }
        }),
    )?;
    for id in [1, 2] {
        let port = start(&bgp, &[id], json!({})).await?;
        assert_eq!(
            rx.try_recv()?,
            json!({"running":true,"port":port,"addressFamilies":[id]})
        );
        for _ in 0..2 {
            bgp.call("getRoutes", vec![json!(id)]).await?;
        }
        assert!(rx.try_recv().is_err());
        bgp.shutdown().await;
        assert_eq!(
            rx.try_recv()?,
            json!({"running":false,"addressFamilies":[]})
        );
        bgp.shutdown().await;
        assert!(rx.try_recv().is_err());
    }
    Ok(())
}

#[tokio::test]
async fn bgp_withdraw_backpressure() -> Result<()> {
    let dir = tempdir()?;
    let bgp = service(dir.path())?;
    let (mut s, _) = peer(&bgp, &[1]).await?;
    let source = json!({"groupId":"bulk","prefix":"10.0.0.1","mask":32,"count":4097});
    bgp.call("generateIpv4Routes", vec![source.clone()]).await?;
    let mut sent = 0;
    while sent < 4097 {
        sent += update(&mut s).await?.announced.len();
    }
    assert_eq!(sent, 4097);
    bgp.call("withdrawRouteGroup", vec![source]).await?;
    let mut withdrawn = update(&mut s).await?.withdrawn.len();
    assert!((1..4097).contains(&withdrawn));
    bgp.call(
        "generateIpv4Routes",
        vec![json!({"groupId":"fresh","prefix":"203.0.113.77"})],
    )
    .await?;
    while withdrawn < 4097 {
        let u = update(&mut s).await?;
        assert!(u.announced.is_empty());
        withdrawn += u.withdrawn.len();
    }
    assert_eq!(withdrawn, 4097);
    let u = update(&mut s).await?;
    assert_eq!(u.announced[0].to_string(), "203.0.113.77/32");
    bgp.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn bgp_ipv6_sr_policy_session() -> Result<()> {
    let dir = tempdir()?;
    let bgp = service(dir.path())?;
    let (mut s, open) = peer(&bgp, &[18, 19]).await?;
    assert_eq!(open.families, [family(18), family(19)]);
    for (id, method, endpoint, sz) in [
        (18, "generateIpv6SrPolicyRoutes", "2001:db8::1", 192),
        (19, "generateIpv4SrPolicyRoutes", "192.0.2.1", 96),
    ] {
        let mut cfg = json!({"groupId":"policy","count":2,"endpoint":endpoint,"distinguisher":7,"color":100,"preference":200,"weight":3,"segments":[16001,16002]});
        assert_eq!(bgp.call(method, vec![cfg.clone()]).await?["added"], 2);
        let u = update(&mut s).await?;
        assert_eq!(u.announced.len(), 2);
        for n in &u.announced {
            assert_eq!(n.family, family(id));
            assert_eq!(n.raw[0], sz);
        }
        let detail = bgp.call("getRoutes", vec![json!(id)]).await?;
        for k in [
            "endpoint",
            "distinguisher",
            "color",
            "weight",
            "segments",
            "preference",
        ] {
            assert_eq!(detail["list"][0][k], cfg[k]);
        }
        cfg["segments"] = json!([1048576]);
        assert!(bgp.call(method, vec![cfg.clone()]).await.is_err());
        assert_eq!(
            bgp.call("withdrawRouteGroup", vec![cfg]).await?["deleted"],
            2
        );
        assert_eq!(update(&mut s).await?.withdrawn.len(), 2);
    }
    bgp.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn bgp_link_state_session() -> Result<()> {
    let dir = tempdir()?;
    let bgp = service(dir.path())?;
    let (mut s, open) = peer(&bgp, &[14, 15]).await?;
    assert_eq!(open.families, [family(14), family(15)]);
    for (id, method) in [
        (14, "generateLinkStateRoutes"),
        (15, "generateLinkStateVpnRoutes"),
    ] {
        let cfg = json!({"groupId":"ls","count":2,"routeType":1,"protocolId":3,"routerId":"10.0.0.1","nodeName":"edge","identifier":"0","rd":"65000:1"});
        bgp.call(method, vec![cfg.clone()]).await?;
        let u = update(&mut s).await?;
        assert_eq!(u.announced.len(), 2);
        assert_eq!(u.announced[0].family, family(id));
        assert_ne!(u.announced[0].raw, u.announced[1].raw);
        let attr = u.attributes.unknown.iter().find(|a| a.code == 29).unwrap();
        assert_eq!(hex::encode(&attr.value), "0402000465646765");
        bgp.call("withdrawRouteGroup", vec![cfg]).await?;
        assert_eq!(update(&mut s).await?.withdrawn.len(), 2);
    }
    bgp.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn bgp_unreachability_session() -> Result<()> {
    let dir = tempdir()?;
    let bgp = service(dir.path())?;
    let port = start(&bgp, &[21, 22], json!({})).await?;
    let mut p = json!({"peerIp":LOOPBACK,"peerAs":65002,"holdTime":0,"addressFamily":[21,22],"openCap":[1,2,65,69],
        "unreachabilityCapability":{"code":251,"aggregation":true},"addressFamilyConfig":{"21":{"sendAddPath":true}}});
    bgp.call("configIpv4Peer", vec![p.clone()]).await?;
    let (mut s, open) = establish(port, 65002, 0, true).await?;
    assert!(open.add_path.is_empty());
    assert_eq!(
        open.unknown,
        vec![wire::Capability {
            code: 251,
            value: vec![128]
        }]
    );
    p["unreachabilityCapability"]["code"] = json!(69);
    assert!(bgp.call("configIpv4Peer", vec![p]).await.is_err());
    for (id, method, prefix) in [
        (21, "generateIpv4UnreachabilityRoutes", "10.2.1.1/32"),
        (22, "generateIpv6UnreachabilityRoutes", "2001:db8::1/128"),
    ] {
        let c = json!({"groupId":"bad","prefix":prefix,"reporters":[{"reason":1}]});
        bgp.call(method, vec![c.clone()]).await?;
        let u = update(&mut s).await?;
        let n = &u.announced[0];
        assert_eq!(n.family, family(id));
        let Some(wire::NlriDetail::Unreachability(d)) = n.detail() else {
            panic!()
        };
        assert_eq!(d.reporters[0].router_id.to_string(), "192.0.2.1");
        assert_eq!(d.reporters[0].asn, 65001);
        bgp.call("withdrawRouteGroup", vec![c]).await?;
        let w = update(&mut s).await?;
        assert_eq!(w.withdrawn.len(), 1);
        assert!(w.withdrawn[0].raw.len() < n.raw.len());
    }
    bgp.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn bgp_vpn_evpn_session() -> Result<()> {
    let dir = tempdir()?;
    let bgp = service(dir.path())?;
    let port = start(&bgp, &[3, 4, 5], json!({})).await?;
    bgp.call("configIpv4Peer",vec![json!({"peerIp":LOOPBACK,"peerAs":65002,"holdTime":0,"addressFamily":[3,4,5],"openCap":[1,2,5,65]})]).await?;
    let (mut s, open) = establish(port, 65002, 0, true).await?;
    assert!(open.extended_next_hop.contains(&(family(4), 2)));
    assert!(!open.extended_next_hop.contains(&(family(1), 2)));
    for (id, method, mut cfg) in [
        (
            3,
            "generateEvpnRoutes",
            json!({"routeType":3,"originatingRouterIp":"192.0.2.254"}),
        ),
        (
            4,
            "generateVpnv4Routes",
            json!({"prefix":"10.0.0.0/24","label":16001,"nextHop":"2001:db8::1"}),
        ),
        (
            5,
            "generateVpnv6Routes",
            json!({"prefix":"2001:db8:1::/64","label":16002,"nextHop":"2001:db8::2"}),
        ),
    ] {
        assert_eq!(state(&bgp, id, "Established").await?["peerIp"], LOOPBACK);
        cfg["groupId"] = json!("vpn");
        cfg["rd"] = json!("65000:1");
        cfg["rt"] = json!("65000:100");
        bgp.call(method, vec![cfg.clone()]).await?;
        let u = update(&mut s).await?;
        assert_eq!(u.announced[0].family, family(id));
        assert_eq!(
            u.attributes.extended_communities[0],
            [0, 2, 0xfd, 0xe8, 0, 0, 0, 100]
        );
        if id != 3 {
            assert_eq!(u.attributes.next_hop.unwrap().to_string(), cfg["nextHop"]);
        }
        bgp.call("withdrawRouteGroup", vec![cfg]).await?;
        assert_eq!(update(&mut s).await?.withdrawn[0].family, family(id));
    }
    bgp.shutdown().await;
    Ok(())
}
