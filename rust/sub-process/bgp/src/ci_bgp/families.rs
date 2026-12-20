use super::*;

#[test]
fn bgp_ipv6_sr_policy_codec() -> Result<()> {
    let mut c = json!({"distinguisher":0xdeadbeefu32,"color":123,"endpoint":"2001:db8::1","preference":200,"weight":9,
        "bindingSid":"2001:db8::4","segments":["2001:db8::2","2001:db8::3"]});
    let r = one(18, &c)?;
    assert_eq!(
        hex::encode(&r.nlri.raw),
        "c0deadbeef0000007b20010db8000000000000000000000001"
    );
    let a = &r.attributes.unknown[0];
    assert_eq!(a.code, 23);
    assert_eq!(a.flags, 0xc0);
    assert_eq!(
        hex::encode(&a.value),
        concat!(
            "000f00500c060000000000c81412000020010db8000000000000000000000004",
            "8000310009060000000000090d12000020010db8000000000000000000000002",
            "0d12000020010db8000000000000000000000003"
        )
    );
    let tunnel = a.tunnel_encapsulation().unwrap();
    assert!(tunnel.valid);
    assert_eq!(tunnel.tlvs[0].kind, 15);
    assert_eq!(tunnel.tlvs[0].sub_tlvs.len(), 3);
    assert!(one(19, &c).is_err());
    for (ip, encoded) in [
        ("192.0.2.1", "60deadbeef0000007bc0000201"),
        ("0.0.0.0", "60deadbeef0000007b00000000"),
    ] {
        c["endpoint"] = json!(ip);
        assert_eq!(hex::encode(one(19, &c)?.nlri.raw), encoded);
        assert!(one(18, &c).is_err());
    }
    c["endpoint"] = json!("192.0.2.999");
    assert!(one(19, &c).is_err());
    Ok(())
}

#[test]
fn bgp_sr_policy_mpls_segments() -> Result<()> {
    let mut c = json!({"endpoint":"192.0.2.1","color":1,"distinguisher":1,"segmentType":"mpls","bindingSid":"1048575","segments":["0",16000,"1048575"]});
    let r = one(19, &c)?;
    let attr = &r.attributes.unknown[0];
    let mut bytes = vec![attr.flags, attr.code, attr.value.len() as u8];
    bytes.extend(&attr.value);
    assert_eq!(
        hex::encode(bytes),
        "c01728000f00240d060000fffff0008000190001060000000000ff0106000003e800ff01060000fffff0ff"
    );
    let tunnel = attr.tunnel_encapsulation().unwrap();
    assert!(tunnel.valid);
    let sub = &tunnel.tlvs[0].sub_tlvs;
    assert_eq!(json!(sub[0].value), 1048575);
    let labels = sub[1]
        .sub_tlvs
        .iter()
        .map(|s| json!(s.value))
        .collect::<Vec<_>>();
    assert_eq!(json!(labels), json!([0, 16000, 1048575]));
    for bad in [json!(-1), json!(1048576), json!(1.5)] {
        let mut invalid = c.clone();
        invalid["bindingSid"] = bad.clone();
        assert!(one(19, &invalid).is_err());
        invalid = c.clone();
        invalid["segments"][1] = bad;
        assert!(one(19, &invalid).is_err());
    }
    c["bindingSid"] = json!("2001:db8::2");
    assert!(
        one(19, &c)?.attributes.unknown[0]
            .tunnel_encapsulation()
            .unwrap()
            .valid
    );
    Ok(())
}

#[test]
fn bgp_sr_policy_sequence() -> Result<()> {
    let mut c = fixture(18);
    c["endpoint"] = json!("::ffff");
    c["count"] = json!(3);
    let default = rows(18, &c)?;
    for (i, r) in default.iter().enumerate() {
        let policy = r.nlri.sr_policy().unwrap();
        assert_eq!(policy.distinguisher, 7 + i as u32);
        assert_eq!(policy.endpoint.to_string(), "::ffff");
    }
    c["srPolicyPatterns"] = json!({
        "distinguisher": {"mode":"fixed"},
        "endpoint": {"mode":"increment","step":"1"}
    });
    let policies = rows(18, &c)?
        .into_iter()
        .map(|r| r.nlri.sr_policy().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(policies[1].endpoint.to_string(), "::1:0");
    assert_eq!(policies[2].endpoint.to_string(), "::1:1");
    assert!(policies
        .iter()
        .all(|p| p.color == 100 && p.distinguisher == 7));
    c["endpoint"] = json!("ffff:ffff:ffff:ffff:ffff:ffff:ffff:fffe");
    assert!(rows(18, &c).is_err());
    c["endpoint"] = json!("::1");
    c["distinguisher"] = json!(u32::MAX);
    assert_eq!(
        rows(18, &c)?[0].nlri.sr_policy().unwrap().distinguisher,
        u32::MAX
    );
    c["distinguisher"] = json!("4294967296");
    assert!(rows(18, &c).is_err());
    for (family, start, expected) in [
        (
            18,
            "2001:db8::1",
            ["2001:db8::1", "2001:db8::2", "2001:db8::3"],
        ),
        (
            19,
            "192.0.2.254",
            ["192.0.2.254", "192.0.2.255", "192.0.3.0"],
        ),
    ] {
        let mut input = fixture(family);
        input["count"] = json!(6);
        input["endpoint"] = json!(start);
        input["srPolicyPatterns"] = json!({
            "distinguisher":{"mode":"fixed"},
            "color":{"mode":"increment","step":"100","repeat":3,"cycle":2},
            "endpoint":{"mode":"increment","cycle":3}
        });
        for (i, r) in rows(family, &input)?.iter().enumerate() {
            let p = r.nlri.sr_policy().unwrap();
            assert_eq!(p.distinguisher, 7);
            assert_eq!(p.color, if i < 3 { 100 } else { 200 });
            assert_eq!(p.endpoint.to_string(), expected[i % 3]);
        }
        for bad in [
            json!({"step":"-1"}),
            json!({"repeat":"1.5"}),
            json!({"cycle":"-1"}),
            json!({"mode":"random"}),
        ] {
            input["srPolicyPatterns"]["distinguisher"] = bad;
            assert!(rows(family, &input).is_err());
        }
    }
    assert_eq!(
        rules::sr_policy_endpoint(
            &json!({"endpoint":"::1","srPolicyPatterns":{"endpoint":{
                "mode":"increment","step":(1u128 << 96).to_string()
            }}}),
            1
        )?
        .to_string(),
        "0:1::1"
    );
    for ip in [
        "feff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
        "255.255.255.254",
        "223.255.255.255",
    ] {
        let input = json!({"endpoint":ip,"srPolicyPatterns":{"endpoint":{"mode":"increment"}}});
        assert!(rules::sr_policy_endpoint(&input, 1).is_err());
    }
    Ok(())
}

#[test]
fn bgp_ls_codec() -> Result<()> {
    let mut node = json!({"routeType":1,"protocolId":3,"identifier":"18446744073709551615","asn":"65000","bgpLsId":"0","areaId":"0.0.0.0","routerId":"1.1.1.1","nodeName":"edge"});
    let r = one(14, &node)?;
    assert_eq!(hex::encode(&r.nlri.raw),"0001002d03ffffffffffffffff01000020020000040000fde8020100040000000002020004000000000203000401010101");
    assert_eq!(
        hex::encode(&r.attributes.unknown[0].value),
        "0402000465646765"
    );
    let decoded = wire::LinkState::read(&r.nlri.raw, false)?;
    assert_eq!(decoded.identifier, u64::MAX);
    assert_eq!(decoded.protocol, 3);
    assert!(wire::LinkState::read(&r.nlri.raw[..r.nlri.raw.len() - 1], false).is_err());
    let isis = json!({"routeType":1,"protocolId":1,"identifier":"18446744073709551615","routerId":"0000.0000.ffff","rd":"65536:7"});
    assert_eq!(
        hex::encode(one(15, &isis)?.nlri.raw),
        "0001001f000200010000000701ffffffffffffffff0100000a0203000600000000ffff"
    );
    node["routeType"] = json!(3);
    node["prefix"] = json!("192.0.2.253/25");
    node["prefixMetric"] = json!(0);
    node["ospfRouteType"] = json!(1);
    let r = one(14, &node)?;
    assert!(hex::encode(&r.nlri.raw).ends_with("01080001010109000519c0000280"));
    assert_eq!(
        hex::encode(&r.attributes.unknown[0].value),
        "0483000400000000"
    );
    node["routeType"] = json!(4);
    assert!(one(14, &node).is_err());
    node["prefix"] = json!("2001:db8::abcd/65");
    node["protocolId"] = json!(6);
    node["ospfRouteType"] = Value::Null;
    node["prefixMetric"] = json!(u32::MAX);
    let r = one(14, &node)?;
    assert!(hex::encode(&r.nlri.raw).ends_with("0109000a4120010db80000000000"));
    assert_eq!(
        hex::encode(&r.attributes.unknown[0].value),
        "04830004ffffffff"
    );
    Ok(())
}

#[test]
fn bgp_ls_policy() -> Result<()> {
    let mut cp = json!({"routeType":5,"identifier":0,"protocolId":9,"asn":65000,"routerId":"1.1.1.1","headend":"192.0.2.1",
        "endpoint":"192.0.2.2","color":100,"protocolOrigin":2,"originatorAs":65000,"originatorAddress":"192.0.2.1","discriminator":1});
    let r = one(14, &cp)?;
    assert_eq!(
        hex::encode(&r.nlri.raw),
        concat!(
            "0005004109000000000000000001000018020000040000fde8020400040101010104040004c0000201",
            "022a001802000000c0000202000000640000fde8c000020100000001"
        )
    );
    for ep in ["192.0.2.2", "2001:db8::2"] {
        for org in ["192.0.2.1", "2001:db8::1"] {
            cp["endpoint"] = json!(ep);
            cp["originatorAddress"] = json!(org);
            let r = one(14, &cp)?;
            let mut d = wire::LinkState::read(&r.nlri.raw, false)?.descriptors;
            assert_eq!(wire::ls_tlv(&mut d)?.0, 256);
            let (kind, value) = wire::ls_tlv(&mut d)?;
            assert_eq!(kind, 554);
            let decoded = wire::LinkState::policy_descriptor(value)?;
            assert!(
                decoded.contains(ep)
                    && decoded.contains(org)
                    && decoded.contains("Color 100")
                    && decoded.contains("Discriminator 1")
            );
            assert!(wire::LinkState::policy_descriptor(&value[..value.len() - 1]).is_err());
            assert!(d.is_empty());
        }
    }
    Ok(())
}

#[test]
fn bgp_ls_srv6_parser() -> Result<()> {
    for vpn in [false, true] {
        let mut body = if vpn {
            hex::decode("0000fde800000001")?
        } else {
            vec![]
        };
        body.extend(hex::decode(concat!(
            "070001020304050607",
            "01000018020000040000fde802040004c00002010205000400010001",
            "0107000200020206001020010db8000100020000000000000003"
        ))?);
        let mut raw = vec![0, 6, 0, body.len() as u8];
        raw.extend(body);
        let decoded = wire::LinkState::read(&raw, vpn)?;
        assert_eq!(
            (decoded.kind, decoded.protocol, decoded.identifier),
            (6, 7, 0x0001020304050607)
        );
        assert_eq!(
            decoded.rd,
            if vpn {
                Some(route::rd("65000:1")?)
            } else {
                None
            }
        );
        let mut d = decoded.descriptors;
        assert_eq!(wire::ls_tlv(&mut d)?.0, 256);
        assert_eq!(wire::ls_tlv(&mut d)?, (263, &[0, 2][..]));
        let (kind, sid) = wire::ls_tlv(&mut d)?;
        assert_eq!(kind, 518);
        assert_eq!(
            Ipv6Addr::from(<[u8; 16]>::try_from(sid)?).to_string(),
            "2001:db8:1:2::3"
        );
        assert!(d.is_empty());
        let mut short = &decoded.descriptors[..5];
        assert!(wire::ls_tlv(&mut short).is_err());
    }
    Ok(())
}

#[test]
fn bgp_ls_workspace() -> Result<()> {
    let dir = tempdir()?;
    let mut settings = BgpSettings::new(dir.path())?;
    for (id, key) in [
        (14, "LinkStateRouteConfig"),
        (15, "LinkStateVpnRouteConfig"),
    ] {
        let mut c = fixture(id);
        c["count"] = json!(3);
        c["routeWorkspace"] = json!({"groups":[{"id":key,"config":c.clone()}],"activeGroupId":key});
        settings.save(key, &c)?;
        let restored = settings.get(key);
        assert_eq!(restored, c);
        let routes = rows(id, &restored["routeWorkspace"]["groups"][0]["config"])?;
        assert_eq!(routes[2].overrides["routerId"], "192.0.2.3");
        assert_eq!(routes[2].overrides["vpn"], id == 15);
        assert_eq!(routes[0].nlri.family.app_id(), id);
        c["routeType"] = json!(7);
        assert!(rows(id, &c).is_err());
    }
    Ok(())
}

#[test]
fn bgp_vpn_evpn_generation() -> Result<()> {
    for (name, bytes) in [
        ("65000:4294967295", "0000fde8ffffffff"),
        ("65536:7", "0002000100000007"),
        ("192.0.2.1:65535", "0001c0000201ffff"),
    ] {
        assert_eq!(hex::encode(route::rd(name)?), bytes);
    }
    for invalid in [
        "missing",
        "1:4294967296",
        "65536:65536",
        "192.0.2.1:65536",
        "4294967296:1",
    ] {
        assert!(route::rd(invalid).is_err());
    }
    for id in [4, 5] {
        let mut c = fixture(id);
        c["nlriRules"] =
            json!([{"type":"rd","value":"65000:4294967295"},{"type":"label","value":1048575}]);
        c["count"] = json!(3);
        for r in rows(id, &c)? {
            assert_eq!(r.nlri.rd, Some(route::rd("65000:4294967295")?));
            assert_eq!(r.nlri.labels, [1048575]);
        }
        c["nlriRules"][1]["value"] = json!(1048576);
        assert!(rows(id, &c).is_err());
    }
    for kind in 1..=5 {
        let c = evpn(kind);
        let r = one(3, &c)?;
        assert_eq!(r.nlri.route_type(), Some(kind as u16));
        let e = r.nlri.evpn().unwrap();
        assert_eq!(e.rd, route::rd("65000:1")?);
        if kind != 4 {
            assert_eq!(e.tag, 100);
        }
        if [1, 2, 5].contains(&kind) {
            assert_eq!(e.labels, &[3, 232, 17]);
        }
    }
    Ok(())
}

#[test]
fn bgp_vpn_evpn_schema() -> Result<()> {
    for (kind, key, value) in [
        (1, "esi", "00"),
        (2, "macAddress", "ff"),
        (3, "originatingRouterIp", "invalid"),
        (4, "esImportRt", "00"),
        (5, "gatewayIp", "2001:db8::1"),
    ] {
        let mut c = evpn(kind);
        assert!(one(3, &c).is_ok());
        c[key] = json!(value);
        assert!(one(3, &c).is_err());
    }
    assert!(one(3, &evpn(6)).is_err());
    let mut c = evpn(2);
    c["encapsulationType"] = json!("vxlan");
    c["nlriRules"] = json!([{"type":"vni","value":16777215}]);
    let r = one(3, &c)?;
    assert_eq!(r.nlri.evpn().unwrap().labels, &[255; 3]);
    assert!(r
        .attributes
        .extended_communities
        .contains(&[3, 12, 0, 0, 0, 0, 0, 8]));
    c["nlriRules"][0]["value"] = json!(16777216);
    assert!(one(3, &c).is_err());
    Ok(())
}

#[test]
fn bgp_unreachability_codec() -> Result<()> {
    let mut c = json!({"ip":"192.0.2.0","mask":24,"reporters":[{"routerId":"198.51.100.1","asn":65001,"reason":3,"timestamp":"1733789400"}]});
    let r = one(21, &c)?;
    assert_eq!(
        hex::encode(&r.nlri.raw),
        "001f18c00002010018c63364010000fde9010002000302000800000000675786d8"
    );
    assert_eq!(hex::encode(route::withdrawal(&r.nlri).raw), "000418c00002");
    let Some(wire::NlriDetail::Unreachability(info)) = r.nlri.detail() else {
        panic!()
    };
    assert_eq!(json!(info.reporters), c["reporters"]);
    assert_eq!(info.ip.to_string(), "192.0.2.0");
    assert_eq!(info.mask, 24);
    for (id, ip, mask, encoded) in [
        (21, "198.51.100.193", 25, "000519c6336480"),
        (22, "::", 0, "000100"),
    ] {
        c["ip"] = json!(ip);
        c["mask"] = json!(mask);
        let r = one(id, &c)?;
        assert_eq!(hex::encode(route::withdrawal(&r.nlri).raw), encoded);
        let mut short = &r.nlri.raw[..r.nlri.raw.len() - 1];
        assert!(wire::decode_nlri(&mut short, family(id)?, &Context::default()).is_err());
    }
    Ok(())
}

#[test]
fn bgp_qp_generation_modes() -> Result<()> {
    for id in [8, 9] {
        let mut c = fixture(id);
        c["count"] = json!(4);
        c["routeGrowthMode"] = json!("dqpn");
        c["nlriRules"] = json!([{"type":"dqpn","mode":"increment","start":0,"step":7},{"type":"mpNextHop","mode":"increment","start":"2001:db8::1"}]);
        for (i, r) in rows(id, &c)?.iter().enumerate() {
            let Some(wire::NlriDetail::Qp(q)) = r.nlri.detail() else {
                panic!()
            };
            assert_eq!(q.ip.to_string(), c["prefix"]);
            assert_eq!(q.dqpn, Some(7 * i as u32));
            assert_eq!(
                r.attributes.next_hop.unwrap().to_string(),
                format!("2001:db8::{}", i + 1)
            );
        }
        c["nlriRules"][0] = json!({"type":"dqpn","value":16777216});
        assert!(rows(id, &c).is_err());
        c["routeGrowthMode"] = json!("ip");
        c["nlriRules"] = json!([]);
        let entries = rows(id, &c)?;
        let keys = entries
            .iter()
            .map(|r| route::route_key(&r.nlri))
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(keys.len(), 4);
    }
    Ok(())
}

#[test]
fn bgp_qp_range_increment() -> Result<()> {
    let ip = "fedc:ba98:7654:3210:fedc:ba98:7654:3210";
    let start = u128::from(ip.parse::<Ipv6Addr>()?);
    for bit in [64u32, 80, 92, 96, 112] {
        let mut c = json!({"prefix":ip,"mask":128,"count":3,"ipGenerationMode":"rangeIncrement","ipRangeStartBit":bit.to_string(),"ipStep":2,
            "attributeRules":[{"type":"med","value":42}],"nlriRules":[{"type":"dqpn","value":1},{"type":"mpNextHop","value":"2001:db8::1"}]});
        for (i, r) in rows(9, &c)?.iter().enumerate() {
            let actual = u128::from(r.overrides["ip"].as_str().unwrap().parse::<Ipv6Addr>()?);
            assert_eq!(actual, start + 2 * i as u128);
            assert_eq!(actual >> (128 - bit), start >> (128 - bit));
            assert_eq!(r.overrides["dqpn"], 1);
            assert_eq!(r.attributes.med, Some(42));
            assert_eq!(r.attributes.next_hop.unwrap().to_string(), "2001:db8::1");
        }
        c["prefix"] = json!("ffff:ffff:ffff:ffff:ffff:ffff:ffff:fffe");
        assert!(rows(9, &c).is_err());
    }
    Ok(())
}
