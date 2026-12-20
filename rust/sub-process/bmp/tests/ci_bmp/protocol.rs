use super::*;
use std::collections::BTreeSet;

// Same raw attributes as bmp_as_path_width_detection.js. Keep these independent
// of the encoder so malformed AS_PATH, ORIGIN and NLRI survive construction.
const TEST_NLRI: &[u8] = &[24, 203, 0, 113];
fn path_packet(path_hex: &str, nlri: &[u8], extra: &[u8]) -> Vec<u8> {
    let path = hex::decode(path_hex).unwrap();
    let flags = bgp::attr_flags::TRANSITIVE;
    let mut attrs = vec![
        flags,
        bgp::attr::ORIGIN,
        1,
        bgp::origin::IGP,
        flags,
        bgp::attr::AS_PATH,
        u8::try_from(path.len()).unwrap(),
    ];
    attrs.extend(path);
    attrs.extend([flags, bgp::attr::NEXT_HOP, 4, 192, 0, 2, 254]);
    attrs.extend(extra);
    let len = bgp::HEADER_LEN + bgp::UPDATE_FIXED_LEN + attrs.len() + nlri.len();
    let mut packet = bgp::MARKER.to_vec();
    packet.extend(u16::try_from(len).unwrap().to_be_bytes());
    packet.push(bgp::message::UPDATE);
    packet.extend(0u16.to_be_bytes());
    packet.extend(u16::try_from(attrs.len()).unwrap().to_be_bytes());
    packet.extend(attrs);
    packet.extend(nlri);
    packet
}

fn packed_frame(peer: Peer, draft: Option<u16>, messages: &[u8]) -> Vec<u8> {
    if let Some(kind) = draft {
        return bmp::encode::route_monitoring(&peer, &[(kind, 0, messages)]).unwrap();
    }
    let mut frame = up(peer);
    frame.truncate(bmp::PEER_BODY_OFFSET);
    frame[0] = bmp::V3;
    frame[bmp::TYPE_OFFSET] = bmp::message::ROUTE_MONITORING;
    frame.extend(messages);
    fix_len(&mut frame);
    frame
}

#[test]
fn bmp_as_path_width_detection() {
    // Independent UPDATE fixtures from the five AS_PATH inputs of the same JS case.
    let cases=[
        ("ffffffffffffffffffffffffffffffff002f0200000014400101004002060201000007d1400304c00002fe18cb0071",true,"2001"),
        ("ffffffffffffffffffffffffffffffff002f0200000014400101004002060201000003e9400304c00002fe18cb0071",true,"1001"),
        ("ffffffffffffffffffffffffffffffff002d020000001240010100400204020107d1400304c00002fe18cb0071",false,"2001"),
        ("ffffffffffffffffffffffffffffffff002f020000001440010100400206020200c803e9400304c00002fe18cb0071",false,"200 1001"),
        ("ffffffffffffffffffffffffffffffff0039020000001e4001010040021002020000fde80000fde9020100011170400304c00002fe18cb0071",true,"65000 65001 70000")
    ];
    for (hex, wide, expected) in cases {
        let original = hex::decode(hex).unwrap();
        for bits in [0, 0x20, 0x30, 0x60] {
            let p = router(2, bits);
            let ctx = Context {
                four_octet_asns: bits & flags::TWO_OCTET_ASN == 0,
                ..Default::default()
            };
            for draft in [None, Some(tlv::LEGACY_BGP_MESSAGE), Some(tlv::BGP_MESSAGE)] {
                let frame = packed_frame(p, draft, &original);
                let bmp::Body::RouteMonitoring { messages, tlvs } =
                    bmp::decode_message(&frame).unwrap().body
                else {
                    panic!()
                };
                assert_eq!(messages.len(), 1);
                let (decoded, width) = bmp::decode_marked_update_with_width(
                    &messages[0],
                    &ctx,
                    &tlvs,
                    tlv::PATH_MARKING,
                )
                .unwrap();
                assert_eq!(width, wide);
                assert_eq!(
                    bgp::summary::as_path(&decoded.attributes).to_string(),
                    expected
                );
                assert_eq!(messages[0], original);
                assert_eq!(ctx.four_octet_asns, bits & flags::TWO_OCTET_ASN == 0);
            }
        }
    }
    let narrow = path_packet("020107d1", TEST_NLRI, &[]);
    let wide = path_packet("0201000007d1", TEST_NLRI, &[]);
    assert_eq!(narrow, hex::decode(cases[2].0).unwrap());
    assert_eq!(wide, hex::decode(cases[0].0).unwrap());
    for four_octet_asns in [false, true] {
        let ctx = Context {
            four_octet_asns,
            ..Default::default()
        };
        // The shared BGP codec is strict. Only BMP may retry a different width.
        assert!(bgp::decode_message(if four_octet_asns { &narrow } else { &wide }, &ctx).is_err());
        let decode = |bytes: &[u8]| {
            bmp::decode_marked_update_with_width(bytes, &ctx, &[], tlv::PATH_MARKING)
        };
        for draft in [None, Some(tlv::LEGACY_BGP_MESSAGE), Some(tlv::BGP_MESSAGE)] {
            let peer = router(
                2,
                if four_octet_asns {
                    flags::NONE
                } else {
                    flags::TWO_OCTET_ASN
                },
            );
            let frame = packed_frame(peer, draft, &[narrow.as_slice(), wide.as_slice()].concat());
            let bmp::Body::RouteMonitoring { messages, .. } =
                bmp::decode_message(&frame).unwrap().body
            else {
                panic!()
            };
            assert_eq!(
                messages
                    .iter()
                    .map(|m| decode(m).unwrap().1)
                    .collect::<Vec<_>>(),
                [false, true]
            );
        }
        for path in ["02020001000202010003", "0202fde8fde90201fdea"] {
            let packet = path_packet(path, TEST_NLRI, &[]);
            let other = Context {
                four_octet_asns: !four_octet_asns,
                ..Default::default()
            };
            let expected = bgp::decode_monitored_update(&packet, &ctx, false).unwrap();
            let alternate = bgp::decode_monitored_update(&packet, &other, false).unwrap();
            assert_ne!(expected.attributes.as_path, alternate.attributes.as_path);
            assert_eq!(decode(&packet).unwrap(), (expected, four_octet_asns));
        }
        for path in ["020107", "0200", "0501000007d1", "0202000007"] {
            assert!(
                decode(&path_packet(path, TEST_NLRI, &[])).is_err(),
                "{path}"
            );
        }
        let extra_origin = [bgp::attr_flags::TRANSITIVE, bgp::attr::ORIGIN, 1, 3];
        assert!(decode(&path_packet("020107d1", TEST_NLRI, &extra_origin)).is_err());
        assert!(decode(&path_packet("020107d1", &[33], &[])).is_err());
        assert!(decode(&wide[..wide.len() - 1]).is_err());
        let (eor, width) = decode(&frames::eor(V4).unwrap()).unwrap();
        assert_eq!((eor.eor, width), (Some(V4), four_octet_asns));
        let (empty, width) = decode(&path_packet("", TEST_NLRI, &[])).unwrap();
        assert!(empty.attributes.as_path.is_empty());
        assert_eq!(width, four_octet_asns);
    }
    let ctx = Context {
        four_octet_asns: true,
        add_path: vec![V4],
    };
    let add_path = [42u32.to_be_bytes().as_slice(), TEST_NLRI].concat();
    for (path, expected) in [("020107d1", false), ("0201000007d1", true)] {
        let packet = path_packet(path, &add_path, &[]);
        let (decoded, width) =
            bmp::decode_marked_update_with_width(&packet, &ctx, &[], tlv::PATH_MARKING).unwrap();
        assert_eq!(width, expected);
        assert_eq!(decoded.announced[0].path_id, Some(42));
        assert!(ctx.four_octet_asns);
        assert_eq!(ctx.add_path, [V4]);
    }
    let as4_path = hex::decode("401106020100011170").unwrap();
    for (hex, width, expected) in [
        ("0202fde85ba0", false, "65000 70000"),
        ("02020000fde800005ba0", true, "65000 23456"),
    ] {
        let ctx = Context {
            four_octet_asns: !width,
            ..Default::default()
        };
        let packet = path_packet(hex, TEST_NLRI, &as4_path);
        let (decoded, actual) =
            bmp::decode_marked_update_with_width(&packet, &ctx, &[], tlv::PATH_MARKING).unwrap();
        assert_eq!(actual, width);
        assert_eq!(
            bgp::summary::as_path(&decoded.attributes).to_string(),
            expected
        );
    }

    let invalid = hex::decode(
        "ffffffffffffffffffffffffffffffff002c020000001140010100400203020207400304c00002fe18cb0071",
    )
    .unwrap();
    assert!(bmp::decode_update(&invalid, &Context::default()).is_err());
    let lab = Lab::new();
    let mut s = lab.connect("as-path");
    let valid = packet(0, 1, 100);
    let frame = bmp::encode::route_monitoring(
        &remote(),
        &[
            (tlv::BGP_MESSAGE, 0, &valid),
            (tlv::BGP_MESSAGE, 0, &invalid),
        ],
    )
    .unwrap();
    s.write_all(&frame).unwrap();
    finish_feed(&lab, &mut s);
    assert_eq!(lab.status()["droppedUpdates"], 1);
    let rows = lab.routes();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["ip"], "10.0.0.0");
    assert_eq!(rows[0]["localPref"], 100);
    assert_eq!(lab.status()["invalidFrames"], 0);
    assert_eq!(lab.page(json!({"prefixExact":"203.0.113.0"}))["total"], 0);
    s.write_all(&announce(remote(), 1, 1, 200)).unwrap();
    lab.count("active", 2);
    assert_eq!(lab.routes()[1]["ip"], "10.0.1.0");

    // The old JS case reuses the same NLRI in both UPDATEs. A changed AS
    // number distinguishes an accepted first UPDATE from a stale old row.
    for (draft, kind) in [
        (20, None),
        (19, Some(tlv::LEGACY_BGP_MESSAGE)),
        (20, Some(tlv::BGP_MESSAGE)),
    ] {
        let mut lab = Lab::stopped();
        lab.start(json!({"threadCount":1,"bmpV4TlvDraft":draft}));
        let mut s = lab.connect("inferred");
        let peer = router(2, flags::TWO_OCTET_ASN);
        let before = path_packet("0201000003e9", TEST_NLRI, &[]);
        send(&mut s, &[up(remote()), packed_frame(peer, kind, &before)]);
        finish_feed(&lab, &mut s);
        let original = lab.routes();
        assert_eq!(original.len(), 1);
        assert_eq!(original[0]["asPath"], "1001");
        let bad = path_packet("020107", TEST_NLRI, &[]);
        let pair = [wide.as_slice(), bad.as_slice()].concat();
        s.write_all(&packed_frame(peer, kind, &pair)).unwrap();
        finish_feed(&lab, &mut s);
        let updated = lab.routes();
        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0]["ip"], "203.0.113.0");
        assert_eq!(updated[0]["routeId"], original[0]["routeId"]);
        assert_eq!(updated[0]["asPath"], "2001");
        assert_eq!(lab.status()["droppedUpdates"], 1);
        assert_eq!(lab.status()["invalidFrames"], 0);
        consistent(&lab.db("inferred"));
        lab.reopen();
        let recovered = lab.routes();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0]["routeKey"], updated[0]["routeKey"]);
        assert_eq!(lab.detail(&recovered[0])["asPath"], "2001");
        // Loc-RIB never negotiates the two-octet fallback. Keep the
        // otherwise ambiguous A bit set, exactly as in the JS capture.
        let mut local_peer = local(0);
        local_peer.raw_flags |= flags::TWO_OCTET_ASN;
        local_peer.flags = local_peer.raw_flags;
        let mut local_lab = Lab::stopped();
        local_lab.start(json!({"threadCount":1,"bmpV4TlvDraft":draft}));
        let mut stream = local_lab.connect("loc-as");
        send(
            &mut stream,
            &[
                up(local_peer),
                packed_frame(local_peer, kind, &wide),
                packed_frame(local_peer, kind, &narrow),
            ],
        );
        finish_feed(&local_lab, &mut stream);
        let rows = local_lab.routes();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["asPath"], "2001");
        assert_eq!(local_lab.status()["droppedUpdates"], 1);
        assert_eq!(local_lab.status()["invalidFrames"], 0);
    }
}

fn inspect(frame: &[u8]) -> Value {
    netnexus_codec_packet::parse(
        &json!({"packetData":hex::encode(frame),"startLayer":4,"protocolType":3}),
    )
    .unwrap()["tree"]
        .clone()
}
fn nodes<'a>(tree: &'a Value, name: &str) -> Vec<&'a Value> {
    let mut found = Vec::new();
    if tree["name"] == name {
        found.push(tree);
    }
    for child in rows(&tree["children"]) {
        found.extend(nodes(child, name));
    }
    found
}
fn fix_len(v: &mut [u8]) {
    let len = v.len() as u32;
    v[1..bmp::TYPE_OFFSET].copy_from_slice(&len.to_be_bytes());
}

#[test]
fn bmp_packet_parser() {
    assert_eq!([tlv::STRING, tlv::SYS_DESCR, tlv::SYS_NAME], [0, 1, 2]);
    let start = hex::decode("0300000016040000000c63692d667265652d666f726d").unwrap();
    let bmp::Body::Initiation(items) = bmp::inspect_message(&start).unwrap().body else {
        panic!()
    };
    assert_eq!(items[0].kind, tlv::STRING);
    assert_eq!(items[0].value, b"ci-free-form");
    let first = packet(0, 1, 100);
    let second = packet(1, 1, 200);
    let frame = bmp::encode::route_monitoring(
        &remote(),
        &[
            (tlv::BGP_MESSAGE, 0, &first),
            (tlv::BGP_MESSAGE, 0, &second),
        ],
    )
    .unwrap();
    let bmp::Body::RouteMonitoring { tlvs, .. } = bmp::inspect_message(&frame).unwrap().body else {
        panic!()
    };
    assert_eq!(tlvs.len(), 2);
    for (item, pref) in tlvs.iter().zip([100, 200]) {
        assert_eq!(
            bmp::decode_update(&item.value, &Context::default())
                .unwrap()
                .attributes
                .local_pref,
            Some(pref)
        );
    }
    let repeated = [first.clone(), first.clone()].concat();
    let wire = bmp::encode::route_monitoring(
        &remote(),
        &[
            (tlv::BGP_MESSAGE, 0, &repeated),
            (tlv::BGP_MESSAGE, 0, &first),
        ],
    )
    .unwrap();
    let tree = inspect(&wire);
    let messages = nodes(&tree, "BGP Message");
    assert_eq!(messages.len(), 3);
    for (message, offset) in messages
        .into_iter()
        .zip([54, 54 + first.len(), 60 + 2 * first.len()])
    {
        assert_eq!(message["offset"], offset);
        assert_eq!(message["length"], first.len());
    }
    let joined = rm(remote(), [first, second].concat());
    assert!(bmp::inspect_message(&joined).is_ok());
    let bmp::Body::RouteMonitoring { messages, .. } = bmp::decode_message(&joined).unwrap().body
    else {
        panic!()
    };
    assert_eq!(messages.len(), 2);
    let mut truncated = frame.clone();
    truncated.pop();
    assert!(bmp::inspect_message(&truncated).is_err());
    fix_len(&mut truncated);
    assert!(bmp::inspect_message(&truncated).is_err());
    let mut stream = [start.clone(), frame.clone()].concat();
    assert_eq!(nodes(&inspect(&stream), "BMP Packet").len(), 2);
    let size = bmp::frame_length(&stream).unwrap();
    assert_eq!(size, start.len());
    stream.drain(..size);
    assert_eq!(bmp::frame_length(&stream).unwrap(), frame.len());
}

#[test]
fn bmp_peer_up_common_tlvs() {
    // Captures from 111.pcapng supplied in bmp_peer_up_common_tlvs.js.
    let peer=hex::decode(concat!(
        "04000000d603000100000000000000000000000000000000000000000b01010100000064c0a8e40b6afd11e600015b70",
        "0000000000000000000000000b01010400b30687",
        "ffffffffffffffffffffffffffffffff0031010400c800b4c0a8e40e1402060104000100010202020002064104000000c8",
        "ffffffffffffffffffffffffffffffff00310104006400b4c0a8e40b140206010400010001020202000206410400000064",
        "000100080000000000000000000100020002000000000003000a000000016afd11e600015b7000050006676c6f62616c"
    )).unwrap();
    let rm=hex::decode(concat!(
        "04000000bf00004100000000000000000000000000000000000000000b01010100000064c0a8e40b6afd11e60001815b",
        "000100080000000000000000000300020002000000400003000a000000016afd11e60001815b000500060000676c6f62616c",
        "0006000600000104000100010006000600004104000000640006000200000200000700370000",
        "ffffffffffffffffffffffffffffffff0037020000001b400101024002060201000000644003040b010101800404000000002002010101"
    )).unwrap();
    assert_eq!((peer.len(), rm.len()), (214, 191));
    for indexed in [false, true] {
        assert!(bmp::decode_tlvs(&peer[166..], indexed).is_err());
    }
    let bmp::Body::PeerUp { tlvs, .. } = bmp::decode_message(&peer).unwrap().body else {
        panic!()
    };
    assert_eq!(
        tlvs.iter().map(|v| v.kind).collect::<Vec<_>>(),
        [1, 2, 3, 5]
    );
    assert_eq!(
        tlvs.iter().map(|v| v.index).collect::<Vec<_>>(),
        [Some(0), Some(0), Some(0), None]
    );
    assert_eq!(tlvs[0].value, 1u64.to_be_bytes());
    assert_eq!(hex::encode(&tlvs[2].value), "00016afd11e600015b70");
    assert_eq!(tlvs[3].value, b"global");
    let lab = Lab::new();
    let tree = inspect(&peer);
    assert_eq!(nodes(&tree, "Index").len(), 3);
    assert_eq!(nodes(&tree, "TLV 3: Timestamp").len(), 1);
    assert_eq!(nodes(&tree, "TLV 4: VRF/Table Name").len(), 1);
    assert!(!tree.to_string().contains("Malformed"));
    assert_eq!(tlvs[0].sequence_number(), Some(1));
    assert_eq!(tlvs[2].timestamp(), Some((Some(1), 0x6afd11e6, 0x15b70)));
    for (kind, owners, event) in [
        (bmp::peer_type::GLOBAL, "getBgpSessions", "bmp:routeUpdate"),
        (
            bmp::peer_type::LOC_RIB,
            "getBgpInstances",
            "bmp:instanceRouteUpdate",
        ),
    ] {
        let lab = Lab::new();
        let mut feed = lab.connect("mixed");
        let mut up = peer.clone();
        let mut route = rm.clone();
        for frame in [&mut up, &mut route] {
            frame[bmp::HEADER_LEN] = kind;
        }
        let mut bad_index = up.clone();
        let offset = 166 + bmp::TLV_HEADER_LEN;
        bad_index[offset..offset + bmp::TLV_INDEX_LEN].copy_from_slice(&1u16.to_be_bytes());
        feed.write_all(&bad_index).unwrap();
        finish_feed(&lab, &mut feed);
        let query = || lab.call(owners, vec![lab.client("mixed")]);
        assert!(rows(&query()).is_empty());
        feed.write_all(&up).unwrap();
        finish_feed(&lab, &mut feed);
        let snapshot = query();
        assert_eq!(rows(&snapshot).len(), 1);
        assert_eq!(snapshot[0]["vrfTableNames"], json!(["global"]));
        let meta = &snapshot[0]["peerUpTlvs"];
        assert_eq!(meta[0]["decoded"]["sequenceNumber"], 1);
        assert_eq!(
            meta[2]["decoded"],
            json!({"timestampType":1,"seconds":0x6afd11e6,"microseconds":0x15b70})
        );
        assert_eq!(meta[2]["name"], "Timestamp");
        assert!(meta[2]["valueText"].is_null());
        assert_eq!(meta[3]["valueText"], "global");
        feed.write_all(&route).unwrap();
        finish_feed(&lab, &mut feed);
        let stored = lab.routes();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0]["ip"], "2.1.1.1");
        let meta = &stored[0]["routeTlvs"];
        assert_eq!(meta[0]["decoded"]["sequenceNumber"], 3);
        assert_eq!(
            meta[2]["decoded"],
            json!({"timestampType":1,"seconds":0x6afd11e6,"microseconds":0x1815b})
        );
        let events = lab.events(event);
        let original = query();
        let mut truncated = up.clone();
        truncated.pop();
        up.push(0);
        for mut bad in [truncated, up] {
            fix_len(&mut bad);
            feed.write_all(&bad).unwrap();
            finish_feed(&lab, &mut feed);
            assert_eq!(lab.routes(), stored);
            assert_eq!(lab.events(event), events);
            assert_eq!(query(), original);
        }
        assert_eq!(lab.status()["invalidFrames"], 3);
    }
    for version in [bmp::V3, bmp::V4] {
        let lab = Lab::new();
        let mut feed = lab.connect("legacy");
        let mut frame =
            frames::peer_up(&remote(), &[V4], None, Some("legacy-vrf"), ROUTER_ID, 50000).unwrap();
        frame[0] = version;
        feed.write_all(&frame).unwrap();
        finish_feed(&lab, &mut feed);
        let sessions = lab.call("getBgpSessions", vec![lab.client("legacy")]);
        assert_eq!(rows(&sessions).len(), 1);
        assert_eq!(sessions[0]["vrfTableNames"], json!(["legacy-vrf"]));
    }
    let mut s = lab.connect("captured");
    send(&mut s, &[peer.clone(), rm]);
    lab.count("active", 1);
    let route = lab.routes().remove(0);
    assert_eq!(route["ip"], "2.1.1.1");
    assert_eq!(route["routeTlvs"][0]["valueHex"], "0000000000000003");
    let mut truncated = peer;
    truncated.pop();
    fix_len(&mut truncated);
    assert!(bmp::decode_message(&truncated).is_err());
    s.write_all(&truncated).unwrap();
    finish_feed(&lab, &mut s);
    assert_eq!(lab.status()["invalidFrames"], 1);
    assert_eq!(lab.routes(), [route]);
}

#[test]
fn bmp_prefix_normalization_fast() {
    let mut prefixes = vec![0, u32::MAX, 0x80000001, 0xc00002ff, 0x0afffefd];
    let mut random = 0x12345678u32;
    for _ in 0..128 {
        random = random.wrapping_mul(1664525).wrapping_add(1013904223);
        prefixes.push(random);
    }
    for raw in prefixes {
        for bits in 0..=32u8 {
            let network = raw & u32::MAX.checked_shl(u32::from(32 - bits)).unwrap_or(0);
            let addr = Ipv4Addr::from(network);
            let route = Nlri::ip(Ipv4Addr::from(raw).into(), bits).unwrap();
            assert_eq!(route.prefix, Some((addr.into(), bits)));
            let masked = Nlri::ip(addr.into(), bits).unwrap();
            assert_eq!(
                bgp::encode_nlri(&route, &Context::default()).unwrap(),
                bgp::encode_nlri(&masked, &Context::default()).unwrap()
            );
        }
    }
    let v6 = Nlri::ip("2001:db8:ffff::1".parse().unwrap(), 48).unwrap();
    assert_eq!(v6.to_string(), "2001:db8:ffff::/48");
    assert!(Nlri::ip("192.0.2.1".parse().unwrap(), 33).is_err());
}

#[test]
fn bmp_protocol_correctness() {
    let mut p = remote();
    p.bgp_identifier = ROUTER_ID;
    let frame = frames::peer_up(&p, &[V4], Some(V4), None, ROUTER_ID, 50000).unwrap();
    let bmp::Body::PeerUp { sent, received, .. } = bmp::decode_message(&frame).unwrap().body else {
        panic!()
    };
    assert_eq!(sent.router_id, ROUTER_ID);
    assert_eq!(received.router_id, Ipv4Addr::new(192, 0, 2, 2));
    let forward = sent.negotiate(&received);
    let reverse = received.negotiate(&sent);
    assert_eq!(forward.receive.add_path, [V4]);
    assert!(forward.send.add_path.is_empty());
    assert_eq!(reverse.send.add_path, [V4]);
    assert!(reverse.receive.add_path.is_empty());
    let lab = Lab::new();
    let mut s = lab.connect("addpath");
    for segment in frame.chunks(7) {
        s.write_all(segment).unwrap();
    }
    let make = |id| {
        rm(
            p,
            scenarios::ipv4(&[ip(0)], 1, &[65000], 100, &[], Some(id)).unwrap(),
        )
    };
    send(&mut s, &[make(37), make(38)]);
    lab.count("active", 2);
    assert_eq!(lab.routes()[0]["pathId"], 37);
    assert_eq!(lab.routes()[1]["pathId"], 38);
    assert_ne!(lab.routes()[0]["routeKey"], lab.routes()[1]["routeKey"]);
    send(&mut s, &[down(p)]);
    lab.count("stale", 2);
    assert_eq!(lab.status()["writeFailures"], 0);
    for input in [
        &[bmp::V4, 0, 0, 0, 5, 4][..],
        &[bmp::V4, 0, 0, 0, 6, 0],
        &[2, 0, 0, 0, 6, 4],
    ] {
        assert!(bmp::frame_length(input).is_err());
    }
    verify_isolated_connections();
}

fn verify_isolated_connections() {
    let lab = Lab::new();
    let mut mixed = lab.connect("mixed");
    let mut clean = lab.connect("clean");
    let first = packet(0, 1, 111);
    let second = packet(1, 1, 222);
    let invalid = path_packet(
        "020107d1",
        TEST_NLRI,
        &[bgp::attr_flags::TRANSITIVE, bgp::attr::ORIGIN, 1, 3],
    );
    let keepalive = bgp::encode_message(&bgp::Message::Keepalive, &Context::default()).unwrap();
    let kind = Some(tlv::BGP_MESSAGE);
    let mixed_frame = packed_frame(
        remote(),
        kind,
        &[first, invalid, keepalive, second].concat(),
    );
    let broken = packed_frame(remote(), kind, &packet(8, 1, 333)[..bgp::HEADER_LEN]);
    let valid = packed_frame(remote(), kind, &packet(2, 1, 444));
    let connection = lab.client("mixed")["connectionId"].clone();
    // The next BMP frame must not complete a truncated BGP message. Use
    // the same peer and the same prefix on another TCP feed independently.
    send(&mut mixed, &[up(remote()), mixed_frame, broken, valid]);
    send(&mut clean, &[up(remote()), announce(remote(), 0, 1, 888)]);
    finish_feed(&lab, &mut mixed);
    finish_feed(&lab, &mut clean);
    let status = lab.status();
    assert_eq!(status["activeClientCount"], 2);
    assert_eq!(status["invalidFrames"], 1);
    assert_eq!(status["droppedUpdates"], 2);
    assert_eq!(status["writeFailures"], 0);
    assert_eq!(lab.client("mixed")["connectionId"], connection);
    for (name, expected) in [("mixed", vec![111, 222, 444]), ("clean", vec![888])] {
        let source = lab.client(name)["sourceId"].clone();
        let page = lab.page(json!({"sourceId":source}));
        assert_eq!(page["total"], expected.len());
        let routes = rows(&page["list"]);
        for (index, (row, pref)) in routes.iter().zip(expected).enumerate() {
            assert_eq!(row["ip"], ip(index).to_string());
            assert_eq!(row["localPref"], pref);
            assert_eq!(row["sourceId"], source);
            assert!(row["eorEpoch"].is_null());
        }
        let db = lab.db(name);
        assert_eq!(
            scalar(&db, "SELECT count(*) FROM routes"),
            routes.len() as i64
        );
        consistent(&db);
    }
    drop(mixed);
    lab.online(1);
    clean.write_all(&announce(remote(), 1, 1, 999)).unwrap();
    finish_feed(&lab, &mut clean);
    lab.count("active", 2);
    lab.count("stale", 3);
    assert_eq!(lab.status()["writeFailures"], 0);
}

#[test]
fn bmp_protocol_review_regressions() {
    for p in [remote(), local(1)] {
        let lab = Lab::new();
        let mut s = lab.seed("invalid-down", p, 1);
        let mut invalid = down(p);
        *invalid.last_mut().unwrap() = bmp::peer_down::LOCAL_NOTIFICATION;
        assert!(bmp::decode_message(&invalid).is_err());
        s.write_all(&invalid).unwrap();
        finish_feed(&lab, &mut s);
        assert_eq!(lab.status()["invalidFrames"], 1);
        assert_eq!(lab.routes()[0]["routeState"], "active");
    }
    for (hex,wide,path) in [
        ("ffffffffffffffffffffffffffffffff0038020000001d400101004002060202fde85ba0c01106020100011170400304c00002fe18cb0071",false,"65000 70000"),
        ("ffffffffffffffffffffffffffffffff003c02000000214001010040020a02020000fde800005ba0c01106020100011170400304c00002fe18cb0071",true,"65000 23456"),
        ("ffffffffffffffffffffffffffffffff004c0200000031400101004002060202fde85ba0c01106020100011170400304c00002fec00706fde8c0000201c0120800011170c000020118cb0071",false,"65000 23456"),
        ("ffffffffffffffffffffffffffffffff004c0200000031400101004002060202fde85ba0c01106020100011170400304c00002fec007065ba0c0000201c0120800011170c000020118cb0071",false,"65000 70000")
    ]{
        let ctx=Context{four_octet_asns:wide,..Default::default()};
        let decoded=bmp::decode_update(&hex::decode(hex).unwrap(),&ctx).unwrap();
        assert_eq!(bgp::summary::as_path(&decoded.attributes).to_string(),path);
    }
}

fn binary_rds() -> [[u8; 8]; 2] {
    [frames::rd(7), [0, 2, 0, 0, 0xfd, 0xe8, 0, 7]]
}

#[test]
fn bmp_rd_identity() {
    let lab = Lab::new();
    let mut s = lab.connect("rd");
    for rd in binary_rds() {
        let mut p = remote();
        p.peer_type = bmp::peer_type::L3VPN;
        p.distinguisher = rd;
        let mut l = local(7);
        l.distinguisher = rd;
        send(
            &mut s,
            &[up(p), up(l), announce(p, 0, 1, 100), announce(l, 0, 1, 100)],
        );
    }
    lab.count("active", 4);
    for (method, field) in [
        ("getBgpSessions", "sessionRd"),
        ("getBgpInstances", "instanceRd"),
    ] {
        let owners = lab.call(method, vec![lab.client("rd")]);
        assert_eq!(rows(&owners).len(), 2);
        assert_ne!(owners[0]["ownerKey"], owners[1]["ownerKey"]);
        assert_eq!(owners[0][field], "65000:7");
        assert_eq!(owners[1][field], "65000:7");
        let raw = format!("{field}Raw");
        let mut actual = rows(&owners)
            .iter()
            .map(|o| o[&raw].as_str().unwrap())
            .collect::<Vec<_>>();
        actual.sort_unstable();
        assert_eq!(actual, ["raw:0000fde800000007", "raw:00020000fde80007"]);
        for owner in rows(&owners) {
            let (method, mut args) = if field == "sessionRd" {
                (
                    "getBgpRoutes",
                    vec![
                        lab.client("rd"),
                        owner.clone(),
                        json!(V4.app_id()),
                        json!(1),
                    ],
                )
            } else {
                (
                    "getBgpInstanceRoutes",
                    vec![lab.client("rd"), owner.clone()],
                )
            };
            let found = lab.call(method, args.clone());
            assert_eq!(found["total"], 1);
            assert_eq!(found["list"][0]["ownerKey"], owner["ownerKey"]);
            args[1] = json!({field:"65000:7"});
            assert!(lab.try_call(method, args).is_err());
        }
    }
    let vpn = binary_rds().map(|rd| Nlri {
        family: frames::VPNV4,
        rd: Some(rd),
        labels: vec![101],
        prefix: Some((ip(1).into(), 24)),
        ..Default::default()
    });
    s.write_all(&report(remote(), &update(vpn.into()))).unwrap();
    lab.count("active", 6);
    let page = lab.page(json!({"afi":1,"safi":128,"rd":"65000:7"}));
    assert_eq!(page["total"], 2);
    assert_ne!(page["list"][0]["routeKey"], page["list"][1]["routeKey"]);
    assert_ne!(page["list"][0]["rdRaw"], page["list"][1]["rdRaw"]);
    let mut add = remote();
    add.bgp_identifier = ROUTER_ID;
    let up = frames::peer_up(
        &add,
        &[frames::VPNV4],
        Some(frames::VPNV4),
        None,
        ROUTER_ID,
        50000,
    )
    .unwrap();
    let vpn = binary_rds().map(|rd| Nlri {
        family: frames::VPNV4,
        rd: Some(rd),
        path_id: Some(11),
        labels: vec![101],
        prefix: Some(("203.0.113.0".parse().unwrap(), 24)),
        ..Default::default()
    });
    let ctx = Context {
        add_path: vec![frames::VPNV4],
        ..Default::default()
    };
    let packet =
        bgp::encode_monitored_update(&update(vpn.into()), &ctx, Default::default()).unwrap();
    send(&mut s, &[up, rm(add, packet)]);
    finish_feed(&lab, &mut s);
    let page = lab.page(json!({"afi":1,"safi":128,"prefixExact":"203.0.113.0"}));
    assert_eq!(page["total"], 2);
    let entries = rows(&page["list"]);
    assert_ne!(entries[0]["routeKey"], entries[1]["routeKey"]);
    for (row, rd) in entries.iter().zip(binary_rds()) {
        assert_eq!(row["rdRaw"], format!("raw:{}", hex::encode(rd)));
        assert_eq!(row["pathId"], 11);
        assert_eq!(row["rd"], "65000:7");
        assert_eq!(lab.detail(row), *row);
    }
}

#[test]
fn bmp_persistent_route_key() {
    let lab = Lab::new();
    let s = lab.seed("stable", remote(), 2);
    let old = lab.client("stable");
    let first = lab.routes();
    drop(s);
    lab.online(0);
    let _second = lab.seed("stable", remote(), 2);
    let current = lab.client("stable");
    assert_eq!(old["sourceId"], current["sourceId"]);
    assert_ne!(old["connectionId"], current["connectionId"]);
    for (r, before) in lab.routes().iter().zip(first) {
        for field in ["routeKey", "routeId", "scopeId", "ownerKey"] {
            assert_eq!(r[field], before[field]);
        }
    }
    let _other = lab.seed("other", remote(), 2);
    let all = lab.routes();
    for i in 0..2 {
        assert_eq!(all[i]["routeKey"], all[i + 2]["routeKey"]);
        assert_ne!(all[i]["sourceId"], all[i + 2]["sourceId"]);
        assert_ne!(all[i]["routeId"], all[i + 2]["routeId"]);
        assert_ne!(all[i]["scopeId"], all[i + 2]["scopeId"]);
    }
}

#[test]
fn bmp_route_detail_identity() {
    for p in [local(1), remote()] {
        let lab = Lab::new();
        let mut s = lab.connect("qp");
        let routes = qp_routes();
        s.write_all(&report(p, &update(routes.clone()))).unwrap();
        lab.count("active", 5);
        let list = lab.routes();
        for key in ["routeKey", "routeId"] {
            assert_eq!(
                list.iter()
                    .map(|r| r[key].as_str().unwrap())
                    .collect::<BTreeSet<_>>()
                    .len(),
                5
            );
        }
        for (i, r) in list.iter().enumerate() {
            assert_eq!(r["ip"], "203.0.113.0");
            assert_eq!(r["mask"], 24);
            assert_eq!(r["safi"], 241);
            assert_eq!(lab.detail(r), *r);
            let mut missing = r.clone();
            missing["routeKey"] = json!("missing-route-key");
            assert!(lab.detail(&missing).is_null());
            missing["routeKey"] = r["routeId"].clone();
            assert!(lab.detail(&missing).is_null());
            s.write_all(&report(
                p,
                &BgpUpdate {
                    withdrawn: vec![routes[i].clone()],
                    ..Default::default()
                },
            ))
            .unwrap();
            lab.count("all", 4 - i);
            assert!(lab.detail(r).is_null());
        }
    }
}

#[test]
fn bmp_http_route_key_limits() {
    // Same BGP-LS node descriptors and 40 kB unknown TLV as the HTTP case.
    let mut raw =
        hex::decode("00019c6103000000000000000001000010020000040000fde802030004c0000201fde89c40")
            .unwrap();
    raw.extend(vec![0x5a; 40000]);
    let route = Nlri {
        family: Family {
            afi: bgp::afi::LINK_STATE,
            safi: bgp::safi::LINK_STATE,
        },
        raw,
        ..Default::default()
    };
    let lab = Lab::new();
    let mut stream = lab.connect("node");
    stream
        .write_all(&report(remote(), &update(vec![route])))
        .unwrap();
    finish_feed(&lab, &mut stream);
    let route = lab.routes().remove(0);
    let key = route["routeKey"].as_str().unwrap();
    assert!((65537..262144).contains(&key.len()));
    assert_eq!(lab.detail(&route), route);
    let args = vec![
        json!("PersistedRoutes"),
        json!({"routeKey":key,"pageSize":1}),
    ];
    let external = lab.call("getExternalQuery", args);
    assert_eq!(external["total"], 1);
}

fn attributes() -> BgpUpdate {
    let mut update = update(vec![Nlri::ip("203.0.113.0".parse().unwrap(), 24).unwrap()]);
    let a = &mut update.attributes;
    a.med = Some(10);
    a.local_pref = Some(100);
    a.atomic_aggregate = true;
    a.aggregator = Some((65001, "192.0.2.2".parse().unwrap()));
    a.communities = vec![(65001u32 << 16) | 100];
    a.extended_communities = vec![[0, 2, 0xfd, 0xe9, 0, 0, 0, 100]];
    a.large_communities = vec![[65001, 100, 200]];
    a.originator_id = Some("192.0.2.3".parse().unwrap());
    a.cluster_list = vec!["192.0.2.4".parse().unwrap()];
    a.unknown = vec![
        bgp::Attribute {
            flags: 0xc0,
            code: bgp::attr::OTC,
            value: 65002u32.to_be_bytes().to_vec(),
        },
        bgp::Attribute {
            flags: 0xe0,
            code: 99,
            value: vec![1, 0, 255],
        },
    ];
    update
}

#[test]
fn bmp_route_path_attributes() {
    let mut lab = Lab::new();
    let mut s = lab.connect("attr");
    s.write_all(&report(remote(), &attributes())).unwrap();
    lab.count("active", 1);
    let before = lab.routes().remove(0);
    lab.reopen();
    let row = lab.detail(&before);
    assert_eq!(row["pathAttributes"], before["pathAttributes"]);
    let unknown = rows(&row["pathAttributes"])
        .iter()
        .find(|a| a["typeCode"] == 99)
        .unwrap();
    assert_eq!(unknown["flags"], 0xe0);
    assert_eq!(unknown["rawValueHex"], "0100ff");
    assert_eq!(row["otc"], 65002);
    assert_eq!(row["atomicAggregate"], true);
    assert_eq!(row["communities"], "65001:100");
    assert_eq!(row["largeCommunities"], json!([[65001, 100, 200]]));
    assert_eq!(row["originatorId"], "192.0.2.3");
    assert_eq!(row["clusterList"], json!(["192.0.2.4"]));
}

#[test]
fn bmp_route_detail_readable() {
    let lab = Lab::new();
    let mut s = lab.connect("detail");
    send(
        &mut s,
        &[
            report(remote(), &attributes()),
            history("evpn-announce"),
            history("bgp-ls-announce"),
            history("flowspec-announce"),
        ],
    );
    lab.count("all", 4);
    let snapshot = lab.routes();
    let attr = lab.detail(&snapshot[0]);
    assert_eq!(attr["displayPrefix"], "203.0.113.0/24");
    assert_eq!(attr["asPath"], "65001");
    assert_eq!(attr["nextHop"], "192.0.2.1");
    assert!(rows(&attr["pathAttributes"])
        .iter()
        .any(|a| a["typeCode"] == 99 && a["rawValueHex"] == "0100ff"));
    for r in &snapshot[1..] {
        let detail = lab.detail(r);
        assert!(!detail["displayPrefix"].as_str().unwrap().is_empty());
        assert_eq!(detail["nlriDetail"]["rawNlri"], r["rawNlri"]);
        assert!(detail["addrFamilyName"].is_string());
    }
    assert_eq!(lab.routes(), snapshot);
}

#[test]
fn bmp_route_detail_ui() {
    for p in [remote(), local(10)] {
        let lab = Lab::new();
        let _socket = lab.seed("ui", p, 2);
        let route = lab.routes().remove(0);
        let mut args = selector(&route);
        let method = if args.len() == 2 {
            "getBgpInstanceRouteDetail"
        } else {
            "getBgpRouteDetail"
        };
        args.push(route["routeKey"].clone());
        assert_eq!(lab.call(method, args.clone()), route);
        *args.last_mut().unwrap() = json!("");
        assert!(lab.try_call(method, args.clone()).is_err());
        *args.last_mut().unwrap() = json!("missing");
        assert!(lab.call(method, args).is_null());
    }
}

#[test]
fn bmp_timestamp() {
    let lab = Lab::new();
    let mut s = lab.connect("time");
    let mut p = peer(Ipv4Addr::UNSPECIFIED, 65000, 0);
    p.timestamp_seconds = 1700000000;
    p.timestamp_microseconds = 123456;
    s.write_all(&up(p)).unwrap();
    finish_feed(&lab, &mut s);
    let session = &lab.call("getBgpSessions", vec![lab.client("time")])[0];
    assert_eq!(session["sessionTimestamp"], 1700000000);
    assert_eq!(session["sessionTimestampMicroseconds"], 123456);
    assert_eq!(session["sessionTimestampMs"], 1700000000123u64);
    for (micros, ms) in [(999999, 999), (1000000, 0), (u32::MAX, 0)] {
        p.timestamp_microseconds = micros;
        s.write_all(&up(p)).unwrap();
        finish_feed(&lab, &mut s);
        let state = lab.call("getBgpSessions", vec![lab.client("time")]);
        assert_eq!(state[0]["sessionTimestampMicroseconds"], micros);
        assert_eq!(state[0]["sessionTimestampMs"], 1700000000000u64 + ms);
    }
}

#[test]
fn bmp_v4_parser() {
    let lab = Lab::new();
    let mut s = lab.connect("v4");
    let p = remote();
    let fields = Report {
        sequence: Some(3),
        ..Default::default()
    };
    let frame = fields.encode(&p, &packet(0, 2, 100)).unwrap();
    let decoded = bmp::decode_message(&frame).unwrap();
    assert_eq!(decoded.version, bmp::V4);
    let bmp::Body::RouteMonitoring { tlvs, messages } = decoded.body else {
        panic!()
    };
    assert_eq!(messages.len(), 1);
    assert_eq!(
        tlvs.iter().map(|v| v.kind).collect::<Vec<_>>(),
        [1, 2, 3, 4, 5, 6, 8, 7]
    );
    assert!(tlvs[3].group && tlvs[6].group);
    send(&mut s, &[up(p), frame]);
    lab.count("active", 2);
    let first = lab.routes();
    assert_eq!(first[0]["pathStatus"], 10);
    assert_eq!(first[0]["pathStatusReason"], 9);
    assert!(first[1]["pathStatus"].is_null());
    assert_eq!(first[0]["vrfTableNames"], json!(["global"]));
    assert_eq!(first[0]["routeTlvCount"], 7);
    let add = scenarios::ipv4(&[ip(2)], 1, &[65001], 100, &[], Some(99)).unwrap();
    let marked = Report {
        marking: Some(bmp::path_status::ADD_PATH | bmp::path_status::BEST),
        ..Default::default()
    };
    send(
        &mut s,
        &[marked.encode(&p, &add).unwrap(), announce(p, 3, 1, 200)],
    );
    lab.count("active", 4);
    let list = lab.routes();
    assert_eq!(list[2]["pathId"], 99);
    assert_eq!(list[2]["parseStatus"], 1);
    assert_eq!(list[3]["pathId"], 0);
    assert_eq!(list[3]["parseStatus"], 0);
    let mut legacy = Lab::stopped();
    legacy.start(json!({"bmpV4TlvDraft":19,"threadCount":1}));
    let mut feed = legacy.connect("draft19");
    let marking = bmp::path_status::BEST.to_be_bytes();
    let update = packet(4, 1, 150);
    let v19 = bmp::encode::route_monitoring(
        &p,
        &[
            (tlv::LEGACY_BGP_MESSAGE, 0, &update),
            (tlv::LEGACY_PATH_MARKING, 0, &marking),
        ],
    )
    .unwrap();
    feed.write_all(&v19).unwrap();
    legacy.count("active", 1);
    assert_eq!(legacy.routes()[0]["pathStatus"], bmp::path_status::BEST);
    // Reuse the indexed/group and PEN fixtures from bmp_v4_parser.js
    // on both draft layouts. The group number is not an NLRI index.
    for (lab, feed, bgp, group, marking) in [
        (
            &lab,
            &mut s,
            tlv::BGP_MESSAGE,
            tlv::GROUP,
            tlv::PATH_MARKING,
        ),
        (
            &legacy,
            &mut feed,
            tlv::LEGACY_BGP_MESSAGE,
            tlv::LEGACY_GROUP,
            tlv::LEGACY_PATH_MARKING,
        ),
    ] {
        let packet = |start| {
            scenarios::ipv4(
                &[
                    Ipv4Addr::new(203, 0, start, 0),
                    Ipv4Addr::new(203, 0, start + 1, 0),
                ],
                1,
                &[65000],
                100,
                &[],
                None,
            )
            .unwrap()
        };
        let marked = bmp::GROUP_FLAG | 11;
        let best = [0, 0, 0, 10, 0, bmp::REASON_ROUTER_ID as u8];
        let vendor = [64512u32.to_be_bytes().as_slice(), b"enterprise-route-tlv"].concat();
        let frames = [
            bmp::encode::route_monitoring(
                &p,
                &[
                    (group, marked, &[0, 1, 0, 2]),
                    (marking, marked, &best),
                    (bgp, 0, &packet(120)),
                ],
            )
            .unwrap(),
            bmp::encode::route_monitoring(
                &p,
                &[
                    (marking, 2, &bmp::path_status::BACKUP.to_be_bytes()),
                    (bgp, 0, &packet(122)),
                ],
            )
            .unwrap(),
            bmp::encode::route_monitoring(
                &p,
                &[
                    (1234 | bmp::ENTERPRISE_FLAG, 2, &vendor),
                    (bgp, 0, &packet(128)),
                ],
            )
            .unwrap(),
        ];
        send(feed, &frames);
        finish_feed(lab, feed);
        let row = |i| {
            let result = lab.page(json!({"prefixExact":format!("203.0.{i}.0")}));
            assert_eq!(result["total"], 1);
            result["list"][0].clone()
        };
        let paired = [row(120), row(121)];
        assert_eq!(paired[0]["attrId"], paired[1]["attrId"]);
        for (i, entry) in paired.iter().enumerate() {
            assert_eq!(
                entry["pathStatus"],
                bmp::path_status::BEST | bmp::path_status::PRIMARY
            );
            assert_eq!(entry["pathStatusNames"], json!(["Best", "Primary"]));
            assert_eq!(entry["pathStatusText"], "Best, Primary");
            assert_eq!(entry["pathStatusReason"], bmp::REASON_ROUTER_ID);
            assert_eq!(entry["pathStatusReasonName"], "Not preferred for router ID");
            assert!(entry.get("attrRefCount").is_none());
            let t = rows(&entry["routeTlvs"])
                .iter()
                .find(|v| v["type"] == marking)
                .unwrap();
            assert_eq!(t["rawIndex"], marked);
            assert_eq!(t["group"], true);
            assert_eq!(t["appliedNlriIndex"], i + 1);
        }
        let before = row(122);
        assert_eq!(before["routeTlvCount"], 0);
        assert!(before["pathStatus"].is_null());
        let backup = row(123);
        assert_eq!(backup["pathStatusText"], "Backup");
        assert_eq!(backup["pathStatus"], bmp::path_status::BACKUP);
        assert_eq!(backup["routeTlvCount"], 1);
        assert_eq!(backup["routeTlvs"][0]["type"], marking);
        assert_eq!(backup["routeTlvs"][0]["appliedNlriIndex"], 2);
        assert_eq!(row(128)["routeTlvCount"], 0);
        let enterprise = row(129);
        assert_eq!(enterprise["routeTlvCount"], 1);
        assert_eq!(
            enterprise["routeTlvs"][0],
            json!({
                "type":1234,"rawType":bmp::ENTERPRISE_FLAG|1234,"length":24,"enterprise":true,
                "enterpriseNumber":64512,"valueHex":hex::encode(b"enterprise-route-tlv"),
                "rawValueHex":hex::encode(vendor),"index":2,"rawIndex":2,"group":false,"appliedNlriIndex":2
            })
        );
    }

    let seq = u64::MAX.to_be_bytes();
    for (i, kind) in [vec![], vec![1], vec![0, 1]].into_iter().enumerate() {
        let stamp = [
            kind,
            123456u32.to_be_bytes().to_vec(),
            654321u32.to_be_bytes().to_vec(),
        ]
        .concat();
        let frame = bmp::encode::route_monitoring(
            &p,
            &[
                (tlv::SEQUENCE_NUMBER, 0, &seq),
                (tlv::TIMESTAMP, 0, &stamp),
                (tlv::BGP_MESSAGE, 0, &packet(8 + i, 1, 100)),
            ],
        )
        .unwrap();
        s.write_all(&frame).unwrap();
        finish_feed(&lab, &mut s);
        let page = lab.page(json!({"prefixExact":ip(8+i).to_string()}));
        let meta = &page["list"][0]["routeTlvs"];
        assert_eq!(meta[0]["decoded"]["sequenceNumber"], "18446744073709551615");
        let mut expected = json!({"seconds":123456,"microseconds":654321});
        if i != 0 {
            expected["timestampType"] = json!(1);
        }
        assert_eq!(meta[1]["decoded"], expected);
    }
}

#[test]
fn bmp_vpnv6_mapped_next_hop() {
    let cases=[
        ("ffffffffffffffffffffffffffffffff004f020000003840010100800e3100028018000000000000000000000000000000000000ffffc0a8e401009803e8010000fde80000000120010db801000009","::ffff:192.168.228.1",None),
        ("ffffffffffffffffffffffffffffffff004f020000003840010100800e3100028018000000000000000020010db8000000000000000000000001009803e8010000fde80000000120010db801000009","2001:db8::1",None),
        ("ffffffffffffffffffffffffffffffff0067020000005040010100800e4900028030000000000000000000000000000000000000ffffc0a8e4010000000000000000fe800000000000000000000000000001009803e8010000fde80000000120010db801000009","::ffff:192.168.228.1",Some("fe80::1"))
    ];
    for p in [remote(), local(1)] {
        let lab = Lab::new();
        let mut s = lab.connect("vpnv6");
        s.write_all(&frames::peer_up(&p, &[frames::VPNV6], None, None, ROUTER_ID, 50000).unwrap())
            .unwrap();
        for (hex, hop, ll) in cases {
            let bytes = hex::decode(hex).unwrap();
            let decoded = bmp::decode_update(&bytes, &Context::default()).unwrap();
            assert_eq!(
                decoded
                    .attributes
                    .link_local
                    .map(|a| a.to_string())
                    .as_deref(),
                ll
            );
            s.write_all(&rm(p, bytes)).unwrap();
            finish_feed(&lab, &mut s);
            let list = lab.page(json!({"afi":2,"safi":128}));
            assert_eq!(list["total"], 1);
            let row = &list["list"][0];
            assert_eq!(row["ip"], "2001:db8:100:9::");
            assert_eq!(row["mask"], 64);
            assert_eq!(row["rd"], "65000:1");
            // bmp_vpnv6_mapped_next_hop.js projects both addresses on a 48-byte next hop.
            let expected = ll.map_or_else(|| hop.to_owned(), |local| format!("{hop}, {local}"));
            assert_eq!(row["nextHop"], expected);
            assert_eq!(lab.detail(row)["nextHop"], expected);
        }
    }
}

#[test]
fn bmp_two_updates_keep_first() {
    // Exactly two messages without an intervening EOR. The second message
    // has a complete header and NLRI, but an invalid AS_PATH.
    let good = packet(0, 1, 100);
    let bad = hex::decode(
        "ffffffffffffffffffffffffffffffff002c020000001140010100400203020107400304c00002fe18cb0071",
    )
    .unwrap();
    assert!(bmp::decode_update(&bad, &Context::default()).is_err());
    let pair = [good.as_slice(), bad.as_slice()].concat();
    for p in [remote(), local(0)] {
        let mut cases = vec![(20, packed_frame(p, None, &pair))];
        let event = if p.peer_type == bmp::peer_type::LOC_RIB {
            "bmp:instanceRouteUpdate"
        } else {
            "bmp:routeUpdate"
        };
        for (draft, kind) in [(19, tlv::LEGACY_BGP_MESSAGE), (20, tlv::BGP_MESSAGE)] {
            cases.push((
                draft,
                bmp::encode::route_monitoring(&p, &[(kind, 0, &pair)]).unwrap(),
            ));
            cases.push((
                draft,
                bmp::encode::route_monitoring(&p, &[(kind, 0, &good), (kind, 0, &bad)]).unwrap(),
            ));
        }
        for (draft, frame) in cases {
            let mut lab = Lab::stopped();
            lab.start(json!({"threadCount":1,"bmpV4TlvDraft":draft}));
            let mut feed = lab.connect("two-updates");
            let client = lab.client("two-updates");
            send(&mut feed, &[up(p), frame]);
            finish_feed(&lab, &mut feed);
            let stored = lab.routes();
            assert_eq!(stored.len(), 1);
            assert_eq!(stored[0]["ip"], "10.0.0.0");
            assert_eq!(stored[0]["localPref"], 100);
            assert!(stored[0]["eorEpoch"].is_null());
            assert_eq!(lab.detail(&stored[0]), stored[0]);
            assert_eq!(lab.page(json!({"prefixExact":"203.0.113.0"}))["total"], 0);
            assert_eq!(lab.status()["invalidFrames"], 0);
            assert_eq!(lab.status()["droppedUpdates"], 1);
            let changes = lab.events(event);
            assert_eq!(changes.len(), 1);
            assert_eq!(changes[0]["changedCount"], 1);
            assert_eq!(changes[0]["scopeId"], stored[0]["scopeId"]);
            assert_eq!(changes[0]["sourceId"], client["sourceId"]);
            {
                let db = lab.db("two-updates");
                assert_eq!(scalar(&db, "SELECT count(*) FROM routes"), 1);
                assert_eq!(
                    scalar(
                        &db,
                        "SELECT count(*) FROM routes WHERE ip='10.0.0.0' AND mask=24"
                    ),
                    1
                );
                assert_eq!(scalar(&db, "SELECT count(*) FROM attributes"), 1);
                consistent(&db);
            }
            feed.write_all(&announce(p, 1, 1, 200)).unwrap();
            finish_feed(&lab, &mut feed);
            lab.count("active", 2);
            let after = lab.routes();
            assert_eq!(after[0], stored[0]);
            assert_eq!(after[1]["ip"], "10.0.1.0");
            assert_eq!(after[1]["localPref"], 200);
            assert_eq!(
                lab.client("two-updates")["connectionId"],
                client["connectionId"]
            );
            assert_eq!(lab.client("two-updates")["isOnline"], true);
            assert_eq!(lab.events(event).len(), 2);
            assert_eq!(lab.events(event)[1]["changedCount"], 1);
            assert_eq!(lab.status()["droppedUpdates"], 1);
            assert_eq!(lab.status()["invalidFrames"], 0);
            assert_eq!(lab.status()["writeFailures"], 0);
            lab.reopen();
            let recovered = lab.routes();
            assert_eq!(recovered.len(), 2);
            for (expected, row) in after.iter().zip(&recovered) {
                for field in [
                    "ip",
                    "routeId",
                    "routeKey",
                    "localPref",
                    "asPath",
                    "scopeId",
                ] {
                    assert_eq!(row[field], expected[field], "{field}");
                }
                assert_eq!(row["routeState"], "stale");
                assert_eq!(lab.detail(row), *row);
            }
            let db = lab.db("two-updates");
            assert_eq!(
                scalar(&db, "SELECT count(*) FROM routes WHERE ip='203.0.113.0'"),
                0
            );
            assert_eq!(scalar(&db, "SELECT count(*) FROM routes"), 2);
            consistent(&db);
        }
    }
}

#[test]
fn bmp_batched_update_isolation() {
    // Keep valid UPDATEs on either side of a semantic error when their
    // boundaries are known. A truncated TLV cannot borrow bytes from the next.
    let invalid = hex::decode(
        "ffffffffffffffffffffffffffffffff002c020000001140010100400203020207400304c00002fe18cb0074",
    )
    .unwrap();
    let first = scenarios::ipv4(
        &[
            "203.0.113.0".parse().unwrap(),
            "203.0.114.0".parse().unwrap(),
        ],
        11,
        &[65001],
        111,
        &[(65535, 65535); 4],
        None,
    )
    .unwrap();
    let second = scenarios::ipv4(
        &["203.0.115.0".parse().unwrap()],
        22,
        &[65002],
        222,
        &[],
        None,
    )
    .unwrap();
    let eor = frames::eor(V4).unwrap();
    for p in [remote(), local(0)] {
        for draft in [None, Some(19), Some(20)] {
            let mut lab = Lab::stopped();
            lab.start(json!({"threadCount":1,"bmpV4TlvDraft":draft.unwrap_or(20)}));
            let mut s = lab.connect("batch");
            let (kind, group, marking) = if draft == Some(19) {
                (
                    tlv::LEGACY_BGP_MESSAGE,
                    tlv::LEGACY_GROUP,
                    tlv::LEGACY_PATH_MARKING,
                )
            } else {
                (tlv::BGP_MESSAGE, tlv::GROUP, tlv::PATH_MARKING)
            };
            let best = bmp::path_status::BEST.to_be_bytes();
            let pack = |updates: &[&[u8]], repeat: bool| {
                let bytes = updates.concat();
                if draft.is_none() {
                    return packed_frame(p, None, &bytes);
                }
                let mut fields = vec![
                    (group, bmp::GROUP_FLAG | 1, &[0, 2, 0, 3][..]),
                    (marking, bmp::GROUP_FLAG | 1, &best),
                    (100, 3, b"third-nlri"),
                ];
                if repeat {
                    fields.extend(updates.iter().map(|&u| (kind, 0, u)));
                } else {
                    fields.push((kind, 0, &bytes));
                }
                bmp::encode::route_monitoring(&p, &fields).unwrap()
            };
            s.write_all(&up(p)).unwrap();
            for repeat in [false, true] {
                let name = if p.peer_type == bmp::peer_type::LOC_RIB {
                    "bmp:instanceRouteUpdate"
                } else {
                    "bmp:routeUpdate"
                };
                let before = lab.events(name).len();
                s.write_all(&pack(&[&first, &eor, &invalid, &second], repeat))
                    .unwrap();
                finish_feed(&lab, &mut s);
                let good = lab.routes();
                assert_eq!(good.len(), 3);
                assert_eq!(good[0]["ip"], "203.0.113.0");
                assert_eq!(good[1]["ip"], "203.0.114.0");
                assert_eq!(good[2]["ip"], "203.0.115.0");
                assert!(good.iter().all(|r| r["scopeState"] == "ready"));
                assert_eq!(
                    lab.page(json!({"prefixFilter":"203.0.116.0/24"}))["total"],
                    0
                );
                wait(|| lab.events(name).len(), |n| *n > before);
            }
            assert_eq!(lab.status()["droppedUpdates"], 2);
            assert_eq!(lab.status()["invalidFrames"], 0);
            let prior = lab.routes();
            let end = second.len() - 1;
            let mut bad_marker = second.clone();
            bad_marker[0] = 0;
            let bad_length = |len: usize| {
                let mut packet = second.clone();
                packet[bgp::MARKER.len()..bgp::TYPE_OFFSET]
                    .copy_from_slice(&u16::try_from(len).unwrap().to_be_bytes());
                packet
            };
            let mut truncated = vec![pack(&[&first, &second[..end]], false), pack(&[&[]], false)];
            // A framing error invalidates the container. Use a fresh prefix
            // so a failed rollback cannot hide behind an idempotent replay.
            let new_route = packet(7, 1, 333);
            for bad in [
                vec![0],
                bad_marker,
                bad_length(0),
                bad_length(bgp::HEADER_LEN - 1),
                bad_length(second.len() + 1),
                second[..bgp::HEADER_LEN - 1].to_vec(),
                [&[0][..], second.as_slice()].concat(),
            ] {
                truncated.push(pack(&[&new_route, &eor, &bad], false));
                if draft.is_some() {
                    truncated.push(pack(&[&new_route, &eor, &bad, &second], true));
                }
            }
            if draft.is_some() {
                let mut incomplete_tlv = pack(&[&new_route], true);
                incomplete_tlv.push(0);
                fix_len(&mut incomplete_tlv);
                truncated.extend([
                    pack(&[&first, &second[..end], &second[end..]], true),
                    pack(&[&first, &[], &second], true),
                    incomplete_tlv,
                ]);
            }
            let before =
                lab.events("bmp:routeUpdate").len() + lab.events("bmp:instanceRouteUpdate").len();
            for frame in &truncated {
                assert!(bmp::decode_message(frame).is_err());
                s.write_all(frame).unwrap();
            }
            finish_feed(&lab, &mut s);
            assert_eq!(lab.routes(), prior);
            assert_eq!(
                lab.events("bmp:routeUpdate").len() + lab.events("bmp:instanceRouteUpdate").len(),
                before
            );
            assert_eq!(lab.status()["invalidFrames"], truncated.len());
            assert_eq!(lab.status()["droppedUpdates"], 2);
            for repeat in [false, true] {
                let bytes = pack(&[&first, &second], repeat);
                for fragment in bytes.chunks(11) {
                    s.write_all(fragment).unwrap();
                }
                finish_feed(&lab, &mut s);
                let routes = lab.routes();
                assert_eq!(routes.len(), 3);
                for (row, (prefix, pref, hop)) in routes.iter().zip([
                    ("203.0.113.0", 111, "192.0.2.11"),
                    ("203.0.114.0", 111, "192.0.2.11"),
                    ("203.0.115.0", 222, "192.0.2.22"),
                ]) {
                    assert_eq!(row["ip"], prefix);
                    assert_eq!(row["localPref"], pref);
                    assert_eq!(row["nextHop"], hop);
                }
                if draft.is_some() {
                    assert!(routes[0]["pathStatus"].is_null());
                    for row in &routes[1..] {
                        assert_eq!(row["pathStatus"], bmp::path_status::BEST);
                    }
                    assert!(rows(&routes[2]["routeTlvs"])
                        .iter()
                        .any(|t| t["type"] == 100 && t["valueText"] == "third-nlri"));
                }
            }
            s.write_all(&pack(&[&second, &eor], false)).unwrap();
            finish_feed(&lab, &mut s);
            assert!(lab.routes().iter().all(|r| r["scopeState"] == "ready"));
            assert_eq!(lab.status()["writeFailures"], 0);
        }
    }
}
