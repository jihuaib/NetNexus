//! Rust counterparts of the BGP CI cases that need private configuration,
//! generator, RIB or export APIs. Socket-level cases use the public interface.
use super::*;
use config::PeerType;
use netnexus_bgp_codec as wire;
use tempfile::tempdir;

fn speaker(asn: u32, ids: &[u8]) -> Value {
    json!({"localAs":asn,"routerId":"192.0.2.1","addressFamily":ids})
}

fn peer_config(asn: u32, ids: &[u8]) -> Value {
    json!({"peerIp":"192.0.2.2","peerAs":asn,"addressFamily":ids})
}

#[test]
fn bgp_confederation() -> Result<()> {
    let mut cfg = speaker(65001, &[1]);
    let confed = json!({"enabled":true,"identifier":"65000","peers":["65002","65003"]});
    assert_eq!(Config::parse(&cfg)?.confed, 0);
    cfg["confederation"] = json!({"enabled":false,"peers":[""]});
    assert!(Config::parse(&cfg)?.members.is_empty());
    cfg["confederation"] = confed.clone();
    let c = Config::parse(&cfg)?;
    assert_eq!(
        (c.confed, c.members.as_slice()),
        (65000, &[65002, 65003][..])
    );
    for (asn, ty, advertised) in [
        (65001, PeerType::ConfederationIbgp, 65001),
        (65002, PeerType::ConfederationEbgp, 65001),
        (65100, PeerType::Ebgp, 65000),
    ] {
        let p = PeerConfig::parse(&c, &peer_config(asn, &[1]), false)?;
        assert!(p.peer_type == ty);
        assert_eq!(p.open.asn, advertised);
    }
    for invalid in [json!(0), json!(""), json!(65001), json!("4294967296")] {
        cfg["confederation"]["identifier"] = invalid;
        assert!(Config::parse(&cfg).is_err());
    }
    cfg["confederation"] = confed;
    for invalid in [
        json!([0]),
        json!([""]),
        json!([65000]),
        json!([65001]),
        json!(["4294967296"]),
    ] {
        cfg["confederation"]["peers"] = invalid;
        assert!(Config::parse(&cfg).is_err());
    }
    Ok(())
}

#[test]
fn bgp_four_octet_as() -> Result<()> {
    for local in [
        65000u32, 65535, 65536, 70000, 2147483647, 2147483648, 4200000000, 4200000001, 4294967294,
    ] {
        let mut cfg = speaker(local, &[1]);
        cfg["localAs"] = json!(local.to_string());
        let c = Config::parse(&cfg)?;
        for remote in [
            local,
            if local == 4294967294 {
                local - 1
            } else {
                local + 1
            },
        ] {
            let mut input = peer_config(remote, &[1]);
            let p = PeerConfig::parse(&c, &input, false)?;
            assert_eq!(p.peer_type == PeerType::Ibgp, local == remote);
            let ctx = Context::default();
            let bytes = encode_message(&Message::Open(p.open.clone()), &ctx)?;
            assert_eq!(
                &bytes[20..22],
                &u16::try_from(local).unwrap_or(23456).to_be_bytes()
            );
            let Message::Open(decoded) = wire::decode_message(&bytes, &ctx)? else {
                panic!("missing OPEN")
            };
            assert_eq!(decoded.asn, local);
            assert!(decoded.four_octet_asns);
            input["openCap"] = json!([1, 2]);
            let legacy = PeerConfig::parse(&c, &input, false);
            if local > 65535 || remote > 65535 {
                assert!(legacy.is_err());
            } else {
                assert!(!legacy?.open.negotiate(&decoded).send.four_octet_asns);
            }
        }
    }
    for (my_as, cap) in [(65000u16, 65001u32), (65001, 65000)] {
        let mut frame = hex::decode(
            "ffffffffffffffffffffffffffffffff002501040000005ac0000202080206410400000000",
        )?;
        frame[20..22].copy_from_slice(&my_as.to_be_bytes());
        frame[33..].copy_from_slice(&cap.to_be_bytes());
        let Message::Open(open) = wire::decode_message(&frame, &Context::default())? else {
            panic!()
        };
        assert_eq!(open.asn, cap);
    }
    Ok(())
}

#[test]
fn bgp_database_version_check() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("bgp").join(RIB_FILE);
    assert_eq!(database_files(dir.path(), false)?["exists"], false);
    assert!(!path.parent().unwrap().exists());
    std::fs::create_dir(path.parent().unwrap())?;
    let backup = path.with_extension("backup");
    std::fs::write(&backup, b"keep-backup")?;
    let db = rusqlite::Connection::open(&path)?;
    db.execute_batch(
        "CREATE TABLE marker(id INTEGER); INSERT INTO marker VALUES (77); PRAGMA user_version=99",
    )?;
    drop(db);
    assert!(Rib::open(&path).is_err());
    let db = rusqlite::Connection::open(&path)?;
    assert_eq!(
        db.query_row("SELECT id FROM marker", [], |r| r.get::<_, i64>(0))?,
        77
    );
    drop(db);
    assert_eq!(database_files(dir.path(), true)?["deleted"], true);
    drop(Rib::open(&path)?);
    let db = rusqlite::Connection::open(&path)?;
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))?,
        2
    );
    db.execute_batch("CREATE TABLE marker(id INTEGER); INSERT INTO marker VALUES (78)")?;
    drop(db);
    drop(Rib::open(&path)?);
    let db = rusqlite::Connection::open(&path)?;
    assert_eq!(
        db.query_row("SELECT id FROM marker", [], |r| r.get::<_, i64>(0))?,
        78
    );
    assert_eq!(std::fs::read(backup)?, b"keep-backup");
    Ok(())
}

#[test]
fn bgp_ipv4_route_workspace() -> Result<()> {
    let dir = tempdir()?;
    let mut settings = BgpSettings::new(dir.path())?;
    let mut configs = vec![];
    for (key, id, name) in [
        ("Ipv4UNCRouteConfig", 1, "unc-first"),
        ("Ipv4LabelRouteConfig", 12, "label-group"),
    ] {
        let mut c = json!({"addressFamily":id,"prefix":"192.0.2.0","mask":24});
        settings.save(key, &c)?;
        assert_eq!(settings.get(key), c);
        c["routeWorkspace"] =
            json!({"groups":[{"id":name,"config":c.clone()}],"activeGroupId":name});
        settings.save(key, &c)?;
        configs.push((key, c));
    }
    for (k, c) in configs {
        assert_eq!(settings.get(k), c);
        assert!(settings.save(k, &Value::Null).is_err());
        assert_eq!(settings.get(k), c);
    }
    Ok(())
}

#[test]
fn bgp_route_workspace_persistence_app() -> Result<()> {
    let dir = tempdir()?;
    let mut configs = vec![];
    let mut settings = BgpSettings::new(dir.path())?;
    for (i, stem) in [
        "Ipv4UNC",
        "Ipv6UNC",
        "Evpn",
        "Vpnv4",
        "Vpnv6",
        "Ipv4Mvpn",
        "Ipv6Mvpn",
        "Ipv4Qp",
        "Ipv6Qp",
        "Ipv4Flowspec",
        "Ipv6Flowspec",
        "Ipv4Label",
        "Ipv6Label",
        "LinkState",
        "LinkStateVpn",
        "Ipv4Multicast",
        "Ipv6Multicast",
        "Ipv6SrPolicy",
        "Ipv4SrPolicy",
        "Ipv4Mdt",
        "Ipv4Unreachability",
        "Ipv6Unreachability",
    ]
    .iter()
    .enumerate()
    {
        let id = i + 1;
        let key = format!("{stem}RouteConfig");
        assert_eq!(route_family(stem)?, id as u8);
        let workspace = json!({"groups":[{"id":stem,"name":stem,"config":{"addressFamily":id,"count":1}}],"activeGroupId":stem});
        settings.save(&key, &json!({"count":1,"routeWorkspace":workspace}))?;
        settings.save(&key, &json!({"count":2}))?;
        configs.push((key, workspace));
    }
    drop(settings);
    let settings = BgpSettings::new(dir.path())?;
    for (key, workspace) in configs {
        assert_eq!(
            settings.get(&key),
            json!({"count":2,"routeWorkspace":workspace})
        );
    }
    Ok(())
}

mod storage;

fn fixture(id: u8) -> Value {
    match id {
        1 | 12 | 16 => json!({"prefix":"192.0.2.0","mask":24,"label":16001}),
        2 | 13 | 17 => json!({"prefix":"2001:db8:1::","mask":64,"label":16002}),
        3 => {
            json!({"routeType":2,"esi":"00000000000000000000","ethernetTagId":100,"macAddress":"00:11:22:33:44:55","ipAddress":"192.0.2.1","rd":"65000:1","encapsulationType":"mpls","nlriRules":[{"type":"label","value":16001}]})
        }
        4 => json!({"prefix":"10.0.0.0","mask":24,"rd":"65000:1","label":16001,"rt":"65000:100"}),
        5 => {
            json!({"prefix":"2001:db8:1::","mask":64,"rd":"65000:2","label":16002,"rt":"65000:101"})
        }
        6 => {
            json!({"routeType":3,"rd":"65000:1","sourceIp":"192.0.2.1","groupIp":"239.1.1.1","originatingRouterIp":"192.0.2.254","rt":"65000:100"})
        }
        7 => {
            json!({"routeType":3,"rd":"65000:2","sourceIp":"2001:db8::1","groupIp":"ff3e::1","originatingRouterIp":"2001:db8::fe"})
        }
        8 => json!({"prefix":"192.0.2.0","mask":24}),
        9 => json!({"prefix":"2001:db8::","mask":64}),
        14 | 15 => {
            json!({"routeType":1,"protocolId":3,"routerId":"192.0.2.1","areaId":"0.0.0.0","asn":65000,"bgpLsId":100,"identifier":"0x0123456789abcdef","rd":"65000:1","nodeName":"R1"})
        }
        18 => {
            json!({"endpoint":"2001:db8::1","color":100,"distinguisher":7,"segments":["2001:db8:1::1","2001:db8:1::2"],"bindingSid":"2001:db8:2::1","weight":3,"preference":200})
        }
        19 => {
            json!({"endpoint":"192.0.2.1","color":100,"distinguisher":7,"segments":[16001,16002],"bindingSid":16000,"weight":3,"preference":200})
        }
        20 => json!({"rd":"65000:1","originatingRouterIp":"192.0.2.254","groupIp":"239.1.1.1"}),
        21 | 22 => {
            json!({"prefix":if id==21{"192.0.2.0/24"}else{"2001:db8::/64"},"reporters":[{"routerId":"192.0.2.1","asn":65001,"reason":3,"timestamp":"18446744073709551615"}]})
        }
        _ => panic!("no generator for family {id}"),
    }
}
const GENERATED: [u8; 20] = [
    1, 2, 3, 4, 5, 6, 7, 8, 9, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22,
];

fn rows(id: u8, c: &Value) -> Result<Vec<route::Route>> {
    route::generate(id, c)?.collect()
}

fn one(id: u8, c: &Value) -> Result<route::Route> {
    let mut result = rows(id, c)?;
    assert_eq!(result.len(), 1);
    Ok(result.remove(0))
}

mod generation;
mod preview;

fn packet(id: u8, c: &Value, ctx: &Context) -> Result<Vec<u8>> {
    let mut r = one(id, c)?;
    if r.attributes.next_hop.is_none() {
        r.attributes.next_hop = Some(
            if family(id)?.afi == wire::afi::IPV6 {
                "2001:db8::ff"
            } else {
                "192.0.2.254"
            }
            .parse()?,
        );
    }
    encode_message(
        &Message::Update(wire::BgpUpdate {
            announced: vec![r.nlri],
            attributes: r.attributes,
            mp_reach: r.mp_reach,
            ..Default::default()
        }),
        ctx,
    )
}
fn decoded(frame: &[u8], ctx: &Context) -> Result<wire::BgpUpdate> {
    let Message::Update(u) = wire::decode_message(frame, ctx)? else {
        anyhow::bail!("not an UPDATE")
    };
    Ok(u)
}
fn raw_attrs(frame: &[u8]) -> Result<Vec<wire::AttributeRef<'_>>> {
    let mut bytes = wire::UpdateSections::read(&frame[wire::HEADER_LEN..])?.attributes;
    let mut attrs = vec![];
    while !bytes.is_empty() {
        attrs.push(wire::AttributeRef::read(&mut bytes)?);
    }
    Ok(attrs)
}

mod families;
fn evpn(kind: u8) -> Value {
    let mut cfg = fixture(3);
    cfg["routeType"] = json!(kind);
    cfg["originatingRouterIp"] = json!("192.0.2.254");
    cfg["prefix"] = json!("198.51.100.33/24");
    cfg["gatewayIp"] = json!("192.0.2.1");
    cfg
}

mod inspection;
