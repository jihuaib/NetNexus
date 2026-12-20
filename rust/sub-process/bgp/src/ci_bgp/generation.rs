use super::*;

fn config(rules: Value) -> Value {
    json!({"prefix":"10.0.0.1","mask":32,"attributeRules":rules})
}

#[test]
fn bgp_nlri_sequence() -> Result<()> {
    let mut c = json!({"prefix":"10.0.0.255","mask":24,"count":6,
        "nlriPatterns":{"prefix":{"mode":"increment","step":1,"repeat":3}},
        "nlriRules":[{"type":"addPath","mode":"increment","start":100,"step":2,"cycle":3}]});
    for (i, r) in rows(1, &c)?.iter().enumerate() {
        assert_eq!(r.nlri.to_string(), format!("10.0.{}.0/24", i / 3));
        assert_eq!(r.nlri.path_id, Some(100 + 2 * (i % 3) as u32));
    }
    c["nlriRules"][0]["start"] = json!(u32::MAX);
    assert!(rows(1, &c).is_err());
    c["nlriPatterns"] = json!({});
    c["nlriRules"] = json!([{"type":"addPath","mode":"fixed","count":2}]);
    for (i, r) in rows(1, &c)?.iter().enumerate() {
        assert_eq!(r.nlri.to_string(), format!("10.0.{}.0/24", i / 2));
        assert_eq!(r.nlri.path_id.unwrap_or_default(), (i % 2) as u32);
    }
    c["nlriRules"] = json!([{"type":"label","mode":"list","values":[17,19],"repeat":2}]);
    assert_eq!(
        rows(12, &c)?
            .iter()
            .map(|r| r.nlri.labels[0])
            .collect::<Vec<_>>(),
        [17, 17, 19, 19, 17, 17]
    );
    c["count"] = json!(0);
    assert!(rows(1, &c).is_err());
    c["count"] = json!(1_000_001);
    assert!(rows(1, &c).is_err());
    Ok(())
}

#[test]
fn bgp_attribute_rules() -> Result<()> {
    let mut c = config(json!([
        {"type":"med","mode":"increment","start":100,"step":3,"repeat":2},
        {"type":"localPref","mode":"list","values":[1000,1001]},
        {"type":"communities","mode":"increment","base":65000,"start":1,"valueCount":2},
        {"type":"extendedCommunities","mode":"increment","subtype":"soo","base":64512,"start":7},
        {"type":"nextHop","mode":"increment","start":"192.0.2.250"},
        {"type":"atomicAggregate"},{"type":"aggregator","as":4294967295u32,"ip":"192.0.2.1"}
    ]));
    c["count"] = json!(6);
    for (i, r) in rows(1, &c)?.iter().enumerate() {
        let i = i as u32;
        let a = &r.attributes;
        assert_eq!(a.med, Some(100 + 3 * (i / 2)));
        assert_eq!(a.local_pref, Some(1000 + i % 2));
        assert_eq!(
            a.communities,
            [(65000 << 16) + 1 + 2 * i, (65000 << 16) + 2 + 2 * i]
        );
        assert_eq!(
            a.extended_communities[0],
            [0, 3, 0xfc, 0, 0, 0, 0, 7 + i as u8]
        );
        assert_eq!(
            a.next_hop.unwrap().to_string(),
            format!("192.0.2.{}", 250 + i)
        );
        assert!(a.atomic_aggregate);
        assert_eq!(a.aggregator, Some((u32::MAX, "192.0.2.1".parse()?)));
    }
    for bad in [
        json!({"type":"origin","value":3}),
        json!({"type":"med","mode":"list","values":[]}),
        json!({"type":"med","mode":"random","min":5,"max":4}),
        json!({"type":"custom","typeCode":1,"flags":192,"value":"ff"}),
        json!({"type":"largeCommunities","value":"1:2"}),
        json!({"type":"communities","mode":"increment","base":0,"valueCount":1025}),
    ] {
        assert!(rows(1, &config(json!([bad]))).is_err(), "{bad}");
    }
    Ok(())
}

#[test]
fn bgp_random_as_path_generation() -> Result<()> {
    let mut c = config(
        json!([{"type":"asPath","mode":"random","min":64512,"max":64514,"minLength":1,"maxLength":3}]),
    );
    c["count"] = json!(50);
    for r in rows(1, &c)? {
        assert!((1..=3).contains(&r.attributes.as_path.len()));
        assert!(r
            .attributes
            .as_path
            .iter()
            .all(|v| (64512..=64514).contains(v)));
    }
    assert!(one(1, &fixture(1))?.attributes.as_path.is_empty());
    c["attributeRules"][0]["max"] = json!(9);
    assert!(rows(1, &c).is_err());
    c["attributeRules"][0]["max"] = json!(64514);
    c["attributeRules"][0]["minLength"] = json!(4);
    assert!(rows(1, &c).is_err());
    Ok(())
}

#[test]
fn bgp_ipv4_attribute_model() -> Result<()> {
    let mut c = config(json!([{"type":"asPath","value":"65000"}]));
    assert_eq!(one(1, &c)?.attributes.segments[0].kind, 2);
    for kind in 1..=4 {
        c["attributeRules"][0]["segmentType"] = json!(kind);
        let r = one(1, &c)?;
        assert_eq!(r.attributes.segments[0].kind, kind);
        assert_eq!(
            r.overrides["pathAttributes"][0]["segments"],
            json!([{"type":kind,"asNumbers":[65000]}])
        );
    }
    c["attributeRules"][0]["segmentType"] = json!(5);
    assert!(one(1, &c).is_err());
    Ok(())
}

#[test]
fn bgp_mixed_as_path() -> Result<()> {
    let c = config(
        json!([{"type":"asPath","segments":[{"segmentType":"3","value":"65003"},
        {"type":"asPath","segmentType":4,"mode":"increment","start":65004,"step":1},
        {"segmentType":2,"mode":"list","values":["100 70000","200"]},
        {"segmentType":1,"mode":"random","min":64512,"max":64512}]}]),
    );
    let route = one(1, &c)?;
    let expected = json!([{"type":3,"asNumbers":[65003]},{"type":4,"asNumbers":[65004]},
        {"type":2,"asNumbers":[100,70000]},{"type":1,"asNumbers":[64512]}]);
    assert_eq!(route.overrides["pathAttributes"][0]["segments"], expected);
    let ctx = Context::default();
    let d = decoded(&packet(1, &c, &ctx)?, &ctx)?;
    assert_eq!(d.attributes.segments, route.attributes.segments);
    assert_eq!(d.attributes.as_path, [65003, 65004, 100, 70000, 64512]);
    let old = Context {
        four_octet_asns: false,
        ..Default::default()
    };
    let frame = packet(1, &c, &old)?;
    let attrs = raw_attrs(&frame)?;
    let path = wire::read_path(attrs.iter().find(|a| a.code == 2).unwrap().value, false)?;
    assert_eq!(path[2].asns, [100, 23456]);
    assert!(attrs.iter().any(|a| a.code == 17));
    assert!(wire::read_path(&[2, 2, 0, 1], false).is_err());
    Ok(())
}

#[test]
fn bgp_ordered_attributes() -> Result<()> {
    let c = config(
        json!([{"type":"med","value":100},{"type":"origin","value":1},
        {"type":"asPath","value":"64512"},{"type":"med","value":200},
        {"type":"nextHop","value":"192.0.2.254"},{"type":"localPref","value":1001},
        {"type":"originatorId","value":"192.0.2.50"},{"type":"clusterList","value":"192.0.2.1 192.0.2.2"},
        {"type":"communities","value":"65000:1"},{"type":"communities","value":"65000:2"},
        {"type":"custom","typeCode":99,"flags":192,"value":"0102"},
        {"type":"custom","typeCode":99,"flags":192,"value":"0304"}]),
    );
    let r = one(1, &c)?;
    for (i, attr) in r.overrides["pathAttributes"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        assert_eq!(attr["type"], c["attributeRules"][i]["type"]);
        assert_eq!(attr["value"], c["attributeRules"][i]["value"]);
    }
    let frame = packet(1, &c, &Context::default())?;
    assert_eq!(
        raw_attrs(&frame)?
            .iter()
            .filter(|a| a.code == 99)
            .map(|a| a.value)
            .collect::<Vec<_>>(),
        [&[1, 2][..], &[3, 4][..]]
    );
    assert_eq!(r.attributes.local_pref, Some(1001));
    assert_eq!(r.attributes.originator_id, Some("192.0.2.50".parse()?));
    assert_eq!(r.attributes.communities, [0xfde80001, 0xfde80002]);
    Ok(())
}

#[test]
fn bgp_configured_attribute_encoding_cache() -> Result<()> {
    let mut c = config(
        json!([{"type":"origin","value":0},{"type":"asPath","value":"64512 70000"},{"type":"med","value":7}]),
    );
    let ctx = Context::default();
    let first = packet(1, &c, &ctx)?;
    let mut copy = packet(1, &c, &ctx)?;
    assert_eq!(copy, first);
    copy.fill(0);
    assert_eq!(packet(1, &c, &ctx)?, first);
    c["attributeRules"][2]["value"] = json!(8);
    let changed = packet(1, &c, &ctx)?;
    assert_ne!(first, changed);
    assert_eq!(decoded(&changed, &ctx)?.attributes.med, Some(8));
    let legacy = Context {
        four_octet_asns: false,
        ..Default::default()
    };
    assert_ne!(packet(1, &c, &legacy)?, changed);
    Ok(())
}

#[test]
fn bgp_tree_node_presence() -> Result<()> {
    let legacy = one(1, &fixture(1))?;
    assert_eq!(
        (legacy.attributes.med, legacy.attributes.local_pref),
        (Some(0), Some(100))
    );
    let empty = one(1, &config(json!([])))?;
    assert_eq!(
        (empty.attributes.med, empty.attributes.local_pref),
        (None, None)
    );
    assert_eq!(empty.overrides["pathAttributes"], json!([]));
    let c = config(
        json!([{"type":"med","value":0},{"type":"asPath","value":""},{"type":"atomicAggregate"}]),
    );
    let a = one(1, &c)?;
    assert_eq!(a.attributes.med, Some(0));
    assert_eq!(a.overrides["pathAttributes"].as_array().unwrap().len(), 3);
    assert!(a.attributes.atomic_aggregate);
    assert!(a.attributes.as_path.is_empty());
    Ok(())
}

#[test]
fn bgp_ipv4_mp_encoding() -> Result<()> {
    let ctx = Context::default();
    for enc in ["auto", "mpReach"] {
        let c = json!({"prefix":"10.90.0.1/32","nlriEncoding":enc,"nextHop":"192.0.2.254"});
        let frame = packet(1, &c, &ctx)?;
        let sections = wire::UpdateSections::read(&frame[wire::HEADER_LEN..])?;
        let is_mp = enc == "mpReach";
        assert_eq!(sections.announced.is_empty(), is_mp);
        let attrs = raw_attrs(&frame)?;
        if is_mp {
            let reach = attrs.iter().find(|a| a.code == 14).unwrap();
            assert_eq!(
                reach.value,
                &[0, 1, 1, 4, 192, 0, 2, 254, 0, 32, 10, 90, 0, 1]
            );
        } else {
            assert_eq!(sections.announced, &[32, 10, 90, 0, 1]);
            assert!(!attrs.iter().any(|a| a.code == 14));
        }
        let u = decoded(&frame, &ctx)?;
        let withdrawal = wire::BgpUpdate {
            mp_reach: is_mp,
            withdrawn: u.announced,
            ..Default::default()
        };
        let frame = encode_message(&Message::Update(withdrawal), &ctx)?;
        assert_eq!(
            wire::UpdateSections::read(&frame[wire::HEADER_LEN..])?
                .withdrawn
                .is_empty(),
            is_mp
        );
        assert_eq!(raw_attrs(&frame)?.iter().any(|a| a.code == 15), is_mp);
        assert_eq!(
            decoded(&frame, &ctx)?.withdrawn[0].to_string(),
            "10.90.0.1/32"
        );
    }
    Ok(())
}

#[test]
fn bgp_label_add_path() -> Result<()> {
    let cfg = Config::parse(&speaker(65000, &[12]))?;
    let c = json!({"peerIp":"192.0.2.1","peerAs":65001,"holdTime":90,"addressFamily":[12],"openCap":[1,65,69],"addressFamilyConfig":{"12":{"sendAddPath":true}}});
    let p = PeerConfig::parse(&cfg, &c, false)?;
    let mut remote = p.open.clone();
    remote.add_path = vec![(family(12)?, 1)];
    let neg = p.open.negotiate(&remote);
    assert_eq!(neg.send.add_path, [family(12)?]);
    assert!(neg.receive.add_path.is_empty());
    remote.add_path.clear();
    assert!(p.open.negotiate(&remote).send.add_path.is_empty());
    let c = json!({"prefix":"192.0.2.1","count":6,"nlriRules":[{"type":"addPath","count":2},{"type":"label","mode":"increment","start":16001}]});
    for (i, r) in rows(12, &c)?.into_iter().enumerate() {
        let mut nlri = r.nlri;
        nlri.path_id.get_or_insert(0);
        let encoded = wire::encode_nlri(&nlri, &neg.send)?;
        let n = wire::decode_nlri(&mut &encoded[..], family(12)?, &neg.send)?;
        assert_eq!(n.path_id, Some((i % 2) as u32));
        assert_eq!(n.labels, [16001 + i as u32]);
        assert_eq!(n.to_string(), format!("192.0.2.{}/32", 1 + i / 2));
    }
    Ok(())
}

#[test]
fn bgp_route_packetization() -> Result<()> {
    let ctx = Context::default();
    for id in [1, 2, 4, 5, 12, 13] {
        let mut c = fixture(id);
        c["count"] = json!(2051);
        if id == 1 || id == 12 {
            c["prefix"] = json!("10.0.0.0");
        }
        let entries = rows(id, &c)?;
        let nlri = entries.iter().map(|r| r.nlri.clone()).collect::<Vec<_>>();
        let mut attrs = entries[0].attributes.clone();
        attrs.next_hop = Some(
            if id % 2 == 0 && id != 2 || id == 1 {
                "192.0.2.254"
            } else {
                "2001:db8::1"
            }
            .parse()?,
        );
        for withdraw in [false, true] {
            let mut u = wire::BgpUpdate {
                attributes: attrs.clone(),
                ..Default::default()
            };
            if withdraw {
                u.withdrawn = nlri.clone()
            } else {
                u.announced = nlri.clone()
            }
            let frames = wire::encode_updates(&u, &ctx)?;
            assert!(frames.len() > 1);
            let mut actual = vec![];
            for frame in frames {
                assert!(frame.len() <= 4096);
                assert_eq!(wire::frame_length(&frame)?, frame.len());
                let d = decoded(&frame, &ctx)?;
                actual.extend(if withdraw { d.withdrawn } else { d.announced });
            }
            assert_eq!(actual.len(), nlri.len());
            for (a, b) in actual.iter().zip(&nlri) {
                assert_eq!(a.prefix, b.prefix);
                assert_eq!(a.rd, b.rd);
                if !withdraw {
                    assert_eq!(a.labels, b.labels)
                }
            }
        }
    }
    Ok(())
}
