//! Compare typed BGP messages, BMP's embedded BGP decoder, packet-inspection
//! trees and the route projections used by the running speaker.
use super::*;
use netnexus_bmp_codec::decode_update as monitored;

fn inspect(frame: &[u8], layer: u8) -> Result<Value> {
    let input = json!({"packetData":hex::encode(frame),"startLayer":layer,"protocolType":2});
    let mut parsed = netnexus_codec_packet::parse(&input).map_err(anyhow::Error::msg)?;
    Ok(parsed["tree"].take())
}
fn nodes(tree: &Value) -> Vec<&Value> {
    let mut out = vec![tree];
    for child in tree["children"].as_array().unwrap() {
        out.extend(nodes(child));
    }
    out
}
fn find<'a>(tree: &'a Value, name: &str) -> &'a Value {
    nodes(tree)
        .into_iter()
        .find(|n| n["name"] == name)
        .unwrap_or_else(|| panic!("missing {name} in {tree}"))
}
fn assert_bounds(tree: &Value) {
    let start = tree["offset"].as_u64().unwrap();
    let end = start + tree["length"].as_u64().unwrap();
    for child in tree["children"].as_array().unwrap() {
        let offset = child["offset"].as_u64().unwrap();
        assert!(offset >= start && offset + child["length"].as_u64().unwrap() <= end);
        assert_bounds(child);
    }
}

#[test]
fn bgp_bmp_utils_boundary() -> Result<()> {
    let mut c = fixture(1);
    c["pathId"] = json!(42);
    c["asPath"] = json!("65001 70000");
    let ctx = Context {
        add_path: vec![family(1)?],
        ..Default::default()
    };
    let frame = packet(1, &c, &ctx)?;
    let update = decoded(&frame, &ctx)?;
    assert_eq!(monitored(&frame, &ctx)?, update);
    assert_eq!(update.announced[0].path_id, Some(42));
    assert_eq!(update.attributes.as_path, [65001, 70000]);
    let bad = &frame[..frame.len() - 1];
    assert!(monitored(bad, &ctx).is_err());
    assert!(decoded(bad, &ctx).is_err());
    assert_eq!(monitored(&frame, &ctx)?, update);
    Ok(())
}

#[test]
fn bgp_packet_parser_consistency() -> Result<()> {
    let ctx = Context::default();
    let open = PeerConfig::parse(
        &Config::parse(&speaker(65000, &[1, 2]))?,
        &peer_config(65001, &[1, 2]),
        false,
    )?
    .open;
    let update = decoded(&packet(1, &fixture(1), &ctx)?, &ctx)?;
    for (msg, id, name) in [
        (Message::Open(open), 1, "OPEN"),
        (Message::Update(update), 2, "UPDATE"),
        (
            Message::Notification {
                code: 2,
                subcode: 2,
                data: vec![0xfd, 0xe8],
            },
            3,
            "NOTIFICATION",
        ),
        (Message::Keepalive, 4, "KEEPALIVE"),
        (Message::RouteRefresh(family(2)?), 5, "ROUTE-REFRESH"),
    ] {
        let frame = encode_message(&msg, &ctx)?;
        let parsed = wire::decode_message(&frame, &ctx)?;
        assert_eq!(parsed, msg);
        let tree = inspect(&frame, 4)?;
        let bgp = find(&tree, "BGP Packet");
        assert_eq!(bgp["length"], frame.len());
        assert_eq!(find(bgp, "Length")["value"], frame.len());
        assert!(find(bgp, "Type")["value"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{id} (")));
        assert!(wire::summary::message(&parsed)
            .to_string()
            .starts_with(&format!("BGP {name}")));
        assert_bounds(&tree);
        let short = &frame[..frame.len() - 1];
        assert!(wire::decode_message(short, &ctx).is_err());
        assert!(inspect(short, 4).is_err());
    }
    Ok(())
}

#[test]
fn bgp_packet_tree_parser() -> Result<()> {
    let empty = hex::decode("ffffffffffffffffffffffffffffffff00170200000000")?;
    let tree = inspect(&empty, 4)?;
    assert_eq!(find(&tree, "BGP Packet")["length"], 23);
    assert_eq!(find(&tree, "Withdrawn Routes Length")["value"], 0);
    assert_eq!(find(&tree, "Path Attributes Length")["value"], 0);
    let mut tcp = hex::decode("00b3c00100000001000000015018ffff00000000")?;
    tcp.extend(&empty);
    tcp.extend(&empty);
    tcp.extend(&empty[..8]);
    let tree = inspect(&tcp, 3)?;
    let offsets = nodes(&tree)
        .iter()
        .filter(|v| v["name"] == "BGP Packet")
        .map(|v| v["offset"].as_u64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(offsets, [20, 43]);
    assert_bounds(&tree);
    let mut corrupt = empty.clone();
    corrupt[0] = 0;
    assert!(inspect(&corrupt, 4).is_err());
    corrupt = empty;
    corrupt[22] = 1;
    assert!(inspect(&corrupt, 4).is_err());
    Ok(())
}

#[test]
fn bgp_packet_parser_addr_family_consistency() -> Result<()> {
    let ctx = Context::default();
    for id in GENERATED {
        let mut c = fixture(id);
        c["nlriEncoding"] = json!("mpReach");
        let reach = packet(id, &c, &ctx)?;
        let sent = decoded(&reach, &ctx)?;
        let withdrawn = route::withdrawal(&sent.announced[0]);
        let unreach = encode_message(
            &Message::Update(wire::BgpUpdate {
                withdrawn: vec![withdrawn],
                mp_reach: true,
                ..Default::default()
            }),
            &ctx,
        )?;
        let f = family(id)?;
        for (announce, frame) in [(true, reach), (false, unreach)] {
            let parsed = decoded(&frame, &ctx)?;
            let n = if announce {
                &parsed.announced[0]
            } else {
                &parsed.withdrawn[0]
            };
            assert_eq!(n.family, f);
            let tree = inspect(&frame, 4)?;
            let bgp = find(&tree, "BGP Packet");
            for (name, expected) in [("AFI", f.afi as u32), ("SAFI", f.safi as u32)] {
                let value = find(bgp, name)["value"].as_str().unwrap();
                assert!(value.starts_with(&format!("{expected} (")), "{value}");
            }
            if announce {
                assert!(find(bgp, "Next Hop")["length"].is_number());
            }
            if announce && matches!(id, 21 | 22) {
                assert!(find(bgp, "Reporter 1")["value"]
                    .as_str()
                    .unwrap()
                    .contains("65001"));
            }
            assert_bounds(&tree);
        }
    }
    Ok(())
}

#[test]
fn bgp_new_addr_family_parser() -> Result<()> {
    let ctx = Context::default();
    for id in [
        3, 4, 5, 6, 7, 8, 9, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22,
    ] {
        let frame = packet(id, &fixture(id), &ctx)?;
        let attrs = raw_attrs(&frame)?;
        let mp = attrs.iter().find(|a| a.code == 14).unwrap();
        let f = family(id)?;
        assert_eq!(&mp.value[..2], &f.afi.to_be_bytes());
        assert_eq!(mp.value[2], f.safi);
        let u = decoded(&frame, &ctx)?;
        assert_eq!(u.announced.len(), 1);
        let n = &u.announced[0];
        assert_eq!(n.family, f);
        let raw = wire::encode_nlri(n, &ctx)?;
        let mut shortened = &raw[..raw.len() - 1];
        assert!(wire::decode_nlri(&mut shortened, f, &ctx).is_err());
        let mut bytes = &raw[..];
        let parsed = wire::decode_nlri(&mut bytes, f, &ctx)?;
        assert_eq!(parsed, *n);
        assert!(bytes.is_empty());
    }
    Ok(())
}

#[test]
fn bgp_route_prefix_display() -> Result<()> {
    let ctx = Context::default();
    let cases = [
        "evpn:ad:esi=00:00:00:00:00:00:00:00:00:00:tag=100",
        "evpn:mac-ip:tag=100:mac=aa:bb:cc:dd:ee:ff:ip=2001:0:0:1::2",
        "evpn:imet:tag=100:origin=192.0.2.1",
        "evpn:es:esi=00:00:00:00:00:00:00:00:00:00:origin=192.0.2.1",
        "2001:db8:1::/64",
    ];
    for (i, prefix) in cases.iter().enumerate() {
        let mut c = evpn((i + 1) as u8);
        c["originatingRouterIp"] = json!("192.0.2.1");
        c["macAddress"] = json!("aa:bb:cc:dd:ee:ff");
        c["ipAddress"] = json!("2001:0:0:1::2");
        c["prefix"] = json!("2001:db8:1::9/64");
        c["gatewayIp"] = json!("2001:db8::1");
        for encap in ["mpls", "vxlan"] {
            c["encapsulationType"] = json!(encap);
            let frame = packet(3, &c, &ctx)?;
            let u = monitored(&frame, &ctx)?;
            assert_eq!(u.announced[0].display_prefix(), *prefix);
            let projection = route::Route::describe(&u.announced[0], &u.attributes);
            assert_eq!(projection["prefix"], *prefix);
        }
    }
    assert_eq!(
        one(18, &fixture(18))?.nlri.display_prefix(),
        "sr-policy:7:100:2001:db8::1"
    );
    assert!(one(6, &fixture(6))?
        .nlri
        .display_prefix()
        .contains("239.1.1.1"));
    Ok(())
}

#[test]
fn bgp_community_decoding() -> Result<()> {
    for (raw, name) in [
        (0xffffff01u32, Some("NO_EXPORT")),
        (0xffffff02, Some("NO_ADVERTISE")),
        (0xffffff03, Some("NO_EXPORT_SUBCONFED")),
        (0xffffff04, Some("NOPEER")),
        (0xffff0000, Some("GRACEFUL_SHUTDOWN")),
        (0xffff0001, Some("ACCEPT_OWN")),
        (0xffff0006, Some("LLGR_STALE")),
        (0xffff0007, Some("NO_LLGR")),
        (0xffff029a, Some("BLACKHOLE")),
        (0xfde80007, None),
        (0, None),
        (0xffffffff, None),
        (0x80000000, None),
    ] {
        let canonical = format!("{}:{}", raw >> 16, raw & 65535);
        let c = json!({"prefix":"203.0.113.0/24","communities":canonical});
        let parsed = decoded(&packet(1, &c, &Context::default())?, &Context::default())?;
        assert_eq!(parsed.attributes.communities, [raw]);
        assert_eq!(
            route::Route::describe(&parsed.announced[0], &parsed.attributes)["communities"][0],
            canonical
        );
        assert_eq!(wire::summary::standard_community(raw), name);
    }
    for invalid in ["-1", "1:65536", "65536:1", "1:2:3", "4294967296"] {
        assert!(one(1, &json!({"prefix":"192.0.2.1","communities":invalid})).is_err());
    }
    Ok(())
}

#[test]
fn bgp_extended_communities() -> Result<()> {
    let value="rt:65000:100 rt:192.0.2.1:100 rt:70000:100 soo:65000:101 soo:192.0.2.1:101 soo:70000:101 hex:030c000000000008";
    let r = one(
        1,
        &json!({"prefix":"203.0.113.0/24","extendedCommunities":value}),
    )?;
    assert_eq!(
        hex::encode(r.attributes.extended_communities.concat()),
        concat!(
            "0002fde8000000640102c000020100640202000111700064",
            "0003fde8000000650103c000020100650203000111700065030c000000000008"
        )
    );
    let display = route::Route::describe(&r.nlri, &r.attributes);
    assert_eq!(
        display["extendedCommunities"],
        json!(value.split_whitespace().collect::<Vec<_>>())
    );
    assert_eq!(display["rt"], "65000:100 192.0.2.1:100 70000:100");
    for invalid in [
        "rt:65000:4294967296",
        "soo:70000:65536",
        "hex:abcd",
        "hex:030c00000000000z",
    ] {
        assert!(one(
            1,
            &json!({"prefix":"203.0.113.0/24","extendedCommunities":invalid})
        )
        .is_err());
    }
    Ok(())
}

#[test]
fn bgp_common_community_parsing() -> Result<()> {
    let ext = [
        ("0002fde800000064", "RT 65000:100"),
        ("0102c00002010064", "RT 192.0.2.1:100"),
        ("0202000111700064", "RT 70000:100"),
        ("0003fde800000065", "SOO 65000:101"),
        ("0103c00002010065", "SOO 192.0.2.1:101"),
        ("0203000111700065", "SOO 70000:101"),
        ("030b000000000064", "Color"),
        ("4004fde849742400", "Bandwidth"),
        ("060001000000002a", "MAC Mobility"),
        ("0601010000003e80", "ESI Label"),
        ("0602aabbccddeeff", "ES-Import"),
        ("0603001122334455", "Router"),
        ("4300000000000001", "NotFound"),
        ("030c000000000008", "Encapsulation"),
        ("0604000605dc0000", "Layer 2"),
        ("0605010000000000", "E-Tree"),
        ("0605000000007d00", "E-Tree"),
        ("8006fde8447a0000", "1000"),
        ("800cfde842c80000", "100"),
        ("800900000000002e", "46"),
        ("8008fde800010000", "Redirect RT 65000:65536"),
        ("8108c00002010064", "Redirect RT 192.0.2.1:100"),
        ("8208000111700064", "Redirect RT 70000:100"),
        ("030b800100000064", "Color 100"),
    ];
    let ctx = Context::default();
    let c = json!({"prefix":"203.0.113.0/24","communities":"65000:100 65535:65281 65535:65282 65535:65283 65535:65284 65535:0 65535:1 65535:6 65535:7 65535:666 0:0 65535:65535",
        "extendedCommunities":ext.iter().map(|(raw,_)|format!("hex:{raw}")).collect::<Vec<_>>()});
    let frame = packet(1, &c, &ctx)?;
    let p = decoded(&frame, &ctx)?;
    assert_eq!(p.attributes.local_pref, Some(100));
    assert_eq!(p.announced[0].to_string(), "203.0.113.0/24");
    assert_eq!(p.attributes.communities.len(), 12);
    let tree = inspect(&frame, 4)?;
    for (i, (raw, label)) in ext.iter().enumerate() {
        let bytes = p.attributes.extended_communities[i];
        assert_eq!(hex::encode(bytes), *raw);
        assert!(!matches!(
            wire::ExtendedCommunity::from(bytes),
            wire::ExtendedCommunity::Unknown
        ));
        let item = find(&tree, &format!("Extended Community {}", i + 1));
        let offset = item["offset"].as_u64().unwrap() as usize;
        assert_eq!(&frame[offset..offset + 8], bytes);
        let text = item["value"].as_str().unwrap();
        assert!(text.contains(label), "{raw} {text} {label}");
    }
    Ok(())
}

#[test]
fn bgp_evpn_srv6_parser() -> Result<()> {
    let mut raw = hex::decode("01190001c000020100010102000000000100000000000000000030")?;
    let mut input = &raw[..];
    let ctx = Context::default();
    let nlri = wire::decode_nlri(&mut input, family(3)?, &ctx)?;
    assert!(input.is_empty());
    assert_eq!(nlri.evpn().unwrap().labels, &[0, 0, 48]);
    let mut attrs = wire::Attributes {
        origin: Some(wire::Origin::Igp),
        next_hop: Some("2001:db8::1".parse()?),
        ..Default::default()
    };
    attrs.unknown.push(wire::Attribute {
        flags: 192,
        code: 40,
        value: hex::decode(
            "0600220001001e0020010db800000000000000000000002300001700010006202040000000",
        )?,
    });
    let msg = Message::Update(wire::BgpUpdate {
        attributes: attrs,
        announced: vec![nlri],
        ..Default::default()
    });
    let frame = encode_message(&msg, &ctx)?;
    let tree = inspect(&frame, 4)?;
    assert_eq!(find(&tree, "SRv6 SID")["value"], "2001:db8::23");
    assert_eq!(find(&tree, "Locator Block Length")["value"], 32);
    assert_eq!(find(&tree, "Function Length")["value"], 64);
    assert_bounds(&tree);
    raw.pop();
    assert!(wire::decode_nlri(&mut &raw[..], family(3)?, &ctx).is_err());
    Ok(())
}

#[test]
fn bgp_evpn_srv6_generation() -> Result<()> {
    let ctx = Context::default();
    for kind in [1, 2, 5] {
        let mut c = evpn(kind);
        c["nlriRules"] = json!([{"type":"srv6L2","value":"2001:db8::23","endpointBehavior":23},
            {"type":"srv6L3","value":"2001:db8::19","endpointBehavior":19}]);
        let frame = packet(3, &c, &ctx)?;
        let attrs = raw_attrs(&frame)?;
        let sid = attrs.iter().filter(|a| a.code == 40).collect::<Vec<_>>();
        assert_eq!(sid.len(), 1);
        assert_eq!(sid[0].value.len(), 74);
        assert_eq!((sid[0].value[0], sid[0].value[37]), (6, 5));
        let tree = inspect(&frame, 4)?;
        let values = nodes(&tree)
            .into_iter()
            .filter(|n| n["name"] == "SRv6 SID")
            .map(|n| n["value"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(values, ["2001:db8::23", "2001:db8::19"]);
        c["nlriRules"][0]["value"] = json!("192.0.2.2");
        assert!(one(3, &c).is_err());
    }
    Ok(())
}

#[test]
fn bgp_srv6_packetization() -> Result<()> {
    let ctx = Context::default();
    let c = json!({"prefix":"10.0.0.1","count":2051,"nlriEncoding":"mpReach","nlriRules":[{"type":"mpNextHop","value":"2001:db8::1"},{"type":"srv6","value":"2001:db8::2"}]});
    let mut entries = rows(1, &c)?;
    let attrs = std::mem::take(&mut entries[0].attributes);
    let u = wire::BgpUpdate {
        announced: entries.into_iter().map(|r| r.nlri).collect(),
        attributes: attrs,
        mp_reach: true,
        ..Default::default()
    };
    let frames = wire::encode_updates(&u, &ctx)?;
    assert!(frames.len() > 1);
    let mut all = vec![];
    for frame in frames {
        assert!(frame.len() <= 4096);
        let decoded = decoded(&frame, &ctx)?;
        assert_eq!(
            decoded.attributes.next_hop.unwrap().to_string(),
            "2001:db8::1"
        );
        assert_eq!(decoded.attributes.unknown, u.attributes.unknown);
        assert!(raw_attrs(&frame)?.iter().any(|a| a.code == 14));
        all.extend(decoded.announced);
    }
    assert_eq!(all, u.announced);
    Ok(())
}

#[test]
fn bgp_family_tree_generation() -> Result<()> {
    let ctx = Context::default();
    for id in [1, 2, 4, 5, 8, 9, 12, 13, 16, 17] {
        let mut c = fixture(id);
        c["attributeRules"] = json!([{"type":"srv6","value":"2001:db8::3"},{"type":"srPolicy","value":{"segments":[16001,16002],"weight":3,"preference":100}}]);
        let frame = packet(id, &c, &ctx)?;
        let attrs = decoded(&frame, &ctx)?.attributes;
        assert_eq!(attrs.unknown.iter().filter(|a| a.code == 23).count(), 1);
        let tunnel = attrs
            .unknown
            .iter()
            .find(|a| a.code == 23)
            .unwrap()
            .tunnel_encapsulation()
            .unwrap();
        assert!(tunnel.valid);
        assert_eq!(tunnel.tlvs[0].kind, 15);
        let policy = &tunnel.tlvs[0].sub_tlvs;
        assert_eq!(json!(policy[0].value), 100);
        assert_eq!(json!(policy[1].sub_tlvs[0].value), 3);
        assert_eq!(json!(policy[1].sub_tlvs[1].value), 16001);
        assert_eq!(json!(policy[1].sub_tlvs[2].value), 16002);
        assert_eq!(
            find(&inspect(&frame, 4)?, "SRv6 SID")["value"],
            "2001:db8::3"
        );
    }
    Ok(())
}

#[test]
fn bgp_family_tree_model() -> Result<()> {
    for id in GENERATED {
        let mut c = fixture(id);
        let rules = json!([{"type":"origin","id":"rule-origin","value":2},{"type":"med","id":"rule-med","value":0}]);
        c["attributeRules"] = rules.clone();
        let r = one(id, &c)?;
        let projected = &r.overrides["pathAttributes"];
        assert_eq!(projected[0]["ruleId"], "rule-origin");
        assert_eq!(projected[1]["ruleId"], "rule-med");
        assert_eq!(projected[0]["value"], 2);
        assert_eq!(projected[1]["value"], 0);
        assert_eq!(r.attributes.origin, Some(wire::Origin::Incomplete));
        assert_eq!(r.attributes.med, Some(0));
        assert_eq!(c["attributeRules"], rules);
        if matches!(id, 18 | 19) {
            assert_eq!(r.overrides["segments"], c["segments"]);
            assert_eq!(r.overrides["weight"], 3);
        }
    }
    Ok(())
}
