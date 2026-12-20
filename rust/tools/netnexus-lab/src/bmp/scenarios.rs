//! Ordered demo and route-history scenarios. The standard client creates the
//! complete sequence before connecting, including timestamps and statistics.
use super::frames::{
    self, eor, local, rd, statistics, Family, Report, GLOBAL, LOCAL_AS, ROUTER_ID,
};
use anyhow::{ensure, Result};
use netnexus_bgp_codec::{self as bgp, afi, safi, Attributes, BgpUpdate, Context, Nlri, Origin};
use netnexus_bmp_codec::{
    self as bmp, encode::initiation, path_status as status, peer_flags as flags, peer_type,
    rib_counter as counter, Peer,
};
use std::net::Ipv4Addr;

type Messages = Vec<(String, Vec<u8>)>;
const IPV4: Family = Family::IPV4_UNICAST;
const IPV6: Family = Family::IPV6_UNICAST;
const EVPN: Family = Family {
    afi: afi::L2VPN,
    safi: safi::EVPN,
};
const LINK_STATE: Family = Family {
    afi: afi::LINK_STATE,
    safi: safi::LINK_STATE,
};
const FLOW: Family = Family {
    afi: afi::IPV4,
    safi: safi::FLOWSPEC,
};
const LABEL: Family = Family {
    afi: afi::IPV4,
    safi: safi::LABELED_UNICAST,
};
const SIX_PE: Family = Family {
    afi: afi::IPV6,
    safi: safi::LABELED_UNICAST,
};
const ADD_BEST: u32 = status::ADD_PATH | status::BEST;
const SELECTED: u32 = status::BEST | status::PRIMARY;
const LENS: &str = "route-lens-lab";
const BLUE: &str = "vrf-blue";
const LABEL_VRF: &str = "vrf-label";
const BAD_LABEL_VRF: &str = "vrf-label-error";
const EVPN_VRF: &str = "vrf-evpn-blue";
const REMOTE_PORT: u16 = 50000;
const PREFIXES_PER_BLOCK: u64 = 250;

fn doc(last: u8) -> Ipv4Addr {
    Ipv4Addr::new(192, 0, 2, last)
}

fn prefix(block: u8, i: u64) -> Ipv4Addr {
    Ipv4Addr::new(
        10,
        block.wrapping_add((i / PREFIXES_PER_BLOCK) as u8),
        (i % PREFIXES_PER_BLOCK) as u8,
        0,
    )
}

fn demo_peer(id: u8, vpn: u32) -> Peer {
    let mut p = frames::peer(
        doc(id),
        u32::from(LOCAL_AS) + u32::from(id) - 2,
        flags::NONE,
    );
    if id == 2 {
        p.bgp_identifier = ROUTER_ID;
    }
    if vpn != 0 {
        p.peer_type = peer_type::L3VPN;
        p.distinguisher = rd(vpn);
    }
    p
}

fn with_flags(p: Peer, bits: u8) -> Peer {
    Peer {
        raw_flags: bits,
        flags: bits,
        ..p
    }
}

fn up(
    p: Peer,
    families: &[Family],
    add: Option<Family>,
    vrf: Option<&str>,
    suffix: u8,
) -> Result<Vec<u8>> {
    frames::peer_up(&p, families, add, vrf, doc(suffix), REMOTE_PORT)
}

pub(crate) fn ipv4(
    prefixes: &[Ipv4Addr],
    next: u8,
    path: &[u32],
    pref: u32,
    communities: &[(u16, u16)],
    path_id: Option<u32>,
) -> Result<Vec<u8>> {
    let mut ctx = Context::default();
    if path_id.is_some() {
        ctx.add_path.push(IPV4);
    }
    let mut update = BgpUpdate::default();
    for &prefix in prefixes {
        let mut route = Nlri::ip(prefix.into(), 24)?;
        route.path_id = path_id;
        update.announced.push(route);
    }
    let hop = if next == 0 {
        Ipv4Addr::UNSPECIFIED
    } else {
        doc(next)
    };
    update.attributes = Attributes {
        next_hop: Some(hop.into()),
        as_path: path.to_vec(),
        origin: Some(Origin::Igp),
        local_pref: Some(pref),
        communities: communities
            .iter()
            .map(|&(asn, id)| (u32::from(asn) << 16) | u32::from(id))
            .collect(),
        ..Default::default()
    };
    bgp::encode_message(&bgp::Message::Update(update), &ctx)
}

fn withdraw(prefix: Ipv4Addr) -> Result<Vec<u8>> {
    let update = BgpUpdate {
        withdrawn: vec![Nlri::ip(prefix.into(), 24)?],
        ..Default::default()
    };
    bgp::encode_message(&bgp::Message::Update(update), &Context::default())
}

fn report(vrf: Option<&str>, flags: Option<u8>, marking: Option<u32>) -> Report<'_> {
    Report {
        vrf,
        flags,
        marking,
        ..Default::default()
    }
}

fn route(p: Peer, fields: Report<'_>, packet: Vec<u8>) -> Result<Vec<u8>> {
    fields.encode(&p, &packet)
}

// These original demonstration UPDATEs include deliberately malformed labels,
// omitted AS_PATHs and non-canonical attribute orders. Preserve their exact bytes
// as BGP inputs. BMP framing, peer headers and TLVs are generated for every run.
fn diagnostic(packet: &str) -> Result<Vec<u8>> {
    let bytes = hex::decode(packet)?;
    ensure!(
        bgp::monitored_frame_length(&bytes)? == bytes.len(),
        "invalid diagnostic packet"
    );
    Ok(bytes)
}

fn plain(
    p: Peer,
    prefix: Ipv4Addr,
    next: u8,
    as_path: &[u32],
    id: Option<u32>,
    fields: Report<'_>,
) -> Result<Vec<u8>> {
    route(p, fields, ipv4(&[prefix], next, as_path, 100, &[], id)?)
}

fn candidates(items: &[u8]) -> Vec<Ipv4Addr> {
    items.iter().map(|&n| Ipv4Addr::new(203, 0, n, 0)).collect()
}

fn lifecycle(
    p: Peer,
    fields: Report<'_>,
    items: &[u8],
    next: u8,
    path: &[u32],
    pref: u32,
    ids: &[u16],
) -> Result<Vec<u8>> {
    let communities: Vec<_> = ids.iter().map(|&id| (LOCAL_AS, id)).collect();
    route(
        p,
        fields,
        ipv4(&candidates(items), next, path, pref, &communities, None)?,
    )
}

pub(super) fn full(count: u64) -> Result<Messages> {
    let mut messages = Vec::new();
    let mut push = |name: &str, data| messages.push((name.to_owned(), data));
    let public = demo_peer(2, 0);
    let add = demo_peer(3, 0);
    let evpn = demo_peer(4, 0);
    let private = demo_peer(5, 200);
    let labelled = demo_peer(6, 201);
    let bad_label = demo_peer(7, 202);
    let extended = with_flags(demo_peer(8, 0), flags::EXTENDED_FLAGS);
    let six_pe = demo_peer(9, 0);
    let ingress = demo_peer(10, 120);
    let link_state = demo_peer(11, 0);
    let egress = demo_peer(12, 120);
    let second = demo_peer(13, 120);
    let loc = local(0);
    let lens_loc = local(120);
    let private_loc = local(100);
    let label_loc = local(102);
    let bad_loc = local(103);
    let evpn_loc = local(200);
    let loc_count = count.clamp(8, 25);
    let inbound = flags::POST_POLICY;
    let outbound = flags::ADJ_RIB_OUT;
    let post_out = outbound | inbound;

    push(
        "initiation",
        initiation("demo-bmp-router", "NetNexus local BMP demo data")?,
    );
    push("peer-up-ipv4", up(public, &[IPV4], None, None, 254)?);
    for i in 0..count {
        let marking = if i == 0 {
            Report {
                marking: Some(SELECTED),
                reason: Some(bmp::REASON_ROUTER_ID),
                ..Default::default()
            }
        } else {
            Report::default()
        };
        push(
            &format!("ipv4-route-{}", i + 1),
            plain(public, prefix(10, i), 254, &[65000, 65100], None, marking)?,
        );
    }
    // An AF-specific Peer Up must not sweep the preceding IPv4 announcements.
    push("peer-up-ipv6-split", up(public, &[IPV6], None, None, 254)?);
    push(
        "statistics-ipv4",
        statistics(
            &public,
            &[IPV4],
            &[
                (counter::PRE_IN, count),
                (counter::POST_IN, count - 1),
                (counter::PRE_OUT, count + 2),
                (counter::POST_OUT, count + 1),
            ],
        )?,
    );
    push(
        "peer-up-extended-flags-rib-out",
        up(extended, &[IPV4], None, None, 254)?,
    );
    push(
        "extended-flags-rib-out-route",
        plain(
            with_flags(extended, flags::EXTENDED_FLAGS | outbound),
            candidates(&[119])[0],
            248,
            &[65006, 65106],
            None,
            report(None, Some(outbound), None),
        )?,
    );
    push(
        "extended-flags-post-policy-rib-out-route",
        plain(
            extended,
            candidates(&[127])[0],
            248,
            &[65006, 65106],
            None,
            report(None, Some(post_out), None),
        )?,
    );

    let pre_in = || report(Some(LENS), None, None);
    let post_in = || report(Some(LENS), Some(inbound), None);
    let pre_out = || report(Some(LENS), Some(outbound), None);
    let after_out = || report(Some(LENS), Some(post_out), None);
    let input = with_flags(ingress, flags::EXTENDED_FLAGS);
    let incoming = &[65008, 65108];
    let outgoing = &[65000, 65008, 65108];
    push(
        "peer-up-route-lens-lifecycle",
        up(ingress, &[IPV4], None, Some(LENS), 210)?,
    );
    push(
        "route-lens-lifecycle-pre-in",
        lifecycle(ingress, pre_in(), &[120], 210, incoming, 100, &[100, 120])?,
    );
    push(
        "route-lens-lifecycle-post-in",
        lifecycle(input, post_in(), &[120], 210, incoming, 220, &[120, 220])?,
    );
    push(
        "route-assurance-inbound-filtered-pre-in",
        lifecycle(
            ingress,
            report(Some(LENS), None, Some(status::FILTERED_IN)),
            &[121],
            210,
            incoming,
            100,
            &[121],
        )?,
    );
    push(
        "route-assurance-pre-in-candidates",
        lifecycle(
            ingress,
            pre_in(),
            &[122, 123, 124, 125],
            210,
            incoming,
            100,
            &[120],
        )?,
    );
    push(
        "route-assurance-post-in-candidates",
        lifecycle(
            input,
            post_in(),
            &[122, 123, 124, 125],
            210,
            incoming,
            220,
            &[120, 220],
        )?,
    );
    push(
        "peer-up-route-lens-egress",
        up(egress, &[IPV4], None, Some(LENS), 212)?,
    );
    push(
        "peer-up-route-assurance-egress",
        up(second, &[IPV4], None, Some(LENS), 213)?,
    );
    let a = with_flags(egress, flags::EXTENDED_FLAGS);
    let b = with_flags(second, flags::EXTENDED_FLAGS);
    push(
        "route-lens-lifecycle-pre-out",
        lifecycle(a, pre_out(), &[120], 210, incoming, 220, &[120, 220])?,
    );
    push(
        "route-lens-lifecycle-post-out",
        lifecycle(a, after_out(), &[120], 1, outgoing, 220, &[220, 999])?,
    );
    push(
        "route-assurance-outbound-filtered-pre-out",
        lifecycle(
            a,
            report(Some(LENS), Some(outbound), Some(status::FILTERED_OUT)),
            &[124],
            210,
            incoming,
            220,
            &[124],
        )?,
    );
    for (name, p, next, community) in [("a", a, 1, 901), ("b", b, 2, 902)] {
        push(
            &format!("route-assurance-multi-egress-{name}-pre-out"),
            lifecycle(p, pre_out(), &[125], 210, incoming, 220, &[125])?,
        );
        push(
            &format!("route-assurance-multi-egress-{name}-post-out"),
            lifecycle(
                p,
                after_out(),
                &[125],
                next,
                outgoing,
                220,
                &[125, community],
            )?,
        );
    }
    push(
        "peer-up-6pe-ipv6-label",
        up(six_pe, &[SIX_PE], None, Some("6pe"), 254)?,
    );
    push(
        "6pe-ipv6-label-route",
        route(
            six_pe,
            report(None, None, Some(status::BEST)),
            diagnostic(SIX_PE_ROUTE)?,
        )?,
    );
    push(
        "peer-up-bgp-ls",
        up(link_state, &[LINK_STATE], None, Some("link-state"), 211)?,
    );
    push(
        "bgp-ls-link-route",
        route(
            link_state,
            report(Some("link-state"), None, None),
            diagnostic(LINK_ROUTE)?,
        )?,
    );

    push("peer-up-add-path", up(add, &[IPV4], Some(IPV4), None, 254)?);
    for i in 0..count.clamp(5, 10) {
        let name = if i == 0 {
            "add-path-routes".to_owned()
        } else {
            format!("add-path-route-{}", i + 1)
        };
        let marking = (i == 0).then_some(status::ADD_PATH | status::BACKUP);
        push(
            &name,
            plain(
                add,
                prefix(20, i),
                253,
                &[65001, 65101],
                Some(1000 + i as u32),
                report(None, None, marking),
            )?,
        );
    }
    push(
        "peer-up-private-rib-in-add-path",
        up(private, &[IPV4], Some(IPV4), Some(BLUE), 254)?,
    );
    push(
        "private-rib-in-add-path-route",
        plain(
            private,
            prefix(200, 0),
            251,
            &[65003, 65103],
            Some(66),
            report(None, None, Some(ADD_BEST)),
        )?,
    );
    let public_route = |peer, n, fields| {
        plain(
            peer,
            candidates(&[n])[0],
            254,
            &[65000, 65100],
            None,
            fields,
        )
    };
    push(
        "public-rib-in-no-add-path-after-private",
        public_route(public, 118, Report::default())?,
    );
    push(
        "public-rib-in-pre-policy-extended-flags-route",
        public_route(public, 126, Report::default())?,
    );
    push(
        "public-rib-in-post-policy-extended-flags-route",
        public_route(
            with_flags(public, flags::EXTENDED_FLAGS),
            126,
            report(None, Some(inbound), None),
        )?,
    );
    push(
        "public-rib-in-all-supported-tlvs-route",
        public_route(
            public,
            128,
            Report {
                sequence: Some(9001),
                ..Default::default()
            },
        )?,
    );
    push(
        "statistics-private-rib-in-add-path",
        statistics(&private, &[IPV4], &[(counter::ADJ_IN, 1)])?,
    );
    push(
        "peer-up-private-rib-in-label-add-path-warning",
        up(labelled, &[IPV4], Some(IPV4), Some(LABEL_VRF), 254)?,
    );
    let add_best = |vrf| report(vrf, None, Some(ADD_BEST));
    push(
        "private-rib-in-label-peer-unicast-add-path-route",
        plain(
            labelled,
            prefix(201, 1),
            250,
            &[65004, 65104],
            Some(68),
            add_best(None),
        )?,
    );
    push(
        "private-rib-in-label-peer-labeled-add-path-warning-route",
        route(labelled, add_best(None), diagnostic(IN_LABEL)?)?,
    );
    push(
        "peer-up-private-rib-in-label-add-path-error",
        up(
            bad_label,
            &[IPV4, LABEL],
            Some(LABEL),
            Some(BAD_LABEL_VRF),
            254,
        )?,
    );
    push(
        "private-rib-in-label-peer-exact-no-label-error-route",
        route(bad_label, add_best(None), diagnostic(IN_NO_LABEL)?)?,
    );
    push("peer-up-evpn", up(evpn, &[EVPN], None, None, 252)?);
    push(
        "evpn-route-1",
        route(evpn, Report::default(), diagnostic(EVPN_FIRST)?)?,
    );
    push(
        "evpn-route-2",
        route(evpn, Report::default(), diagnostic(EVPN_SECOND)?)?,
    );

    push("peer-up-loc-rib", up(loc, &[IPV4], None, Some(GLOBAL), 0)?);
    push(
        "peer-up-route-lens-lifecycle-loc-rib",
        up(lens_loc, &[IPV4], None, Some(LENS), 0)?,
    );
    let selected = || report(Some(LENS), None, Some(SELECTED));
    push(
        "route-lens-lifecycle-loc-rib",
        lifecycle(
            lens_loc,
            selected(),
            &[120],
            210,
            incoming,
            220,
            &[120, 220],
        )?,
    );
    push(
        "route-assurance-selected-loc-rib-routes",
        lifecycle(
            lens_loc,
            selected(),
            &[123, 124, 125],
            210,
            incoming,
            220,
            &[120, 220],
        )?,
    );
    push(
        "peer-up-loc-rib-evpn-add-path-default-rd",
        up(loc, &[IPV4, EVPN], Some(EVPN), Some("global-evpn"), 0)?,
    );
    push(
        "private-loc-rib-evpn-default-rd-add-path-warning-route",
        route(
            evpn_loc,
            add_best(Some(EVPN_VRF)),
            diagnostic(EVPN_PRIVATE)?,
        )?,
    );
    push(
        "peer-up-private-loc-rib-add-path",
        up(private_loc, &[IPV4], Some(IPV4), Some(BLUE), 0)?,
    );
    push(
        "private-loc-rib-add-path-route",
        plain(
            private_loc,
            prefix(100, 0),
            0,
            &[65000],
            Some(55),
            add_best(Some(BLUE)),
        )?,
    );
    push(
        "peer-up-private-loc-rib-label-add-path-warning",
        up(label_loc, &[IPV4], Some(IPV4), Some(LABEL_VRF), 0)?,
    );
    push(
        "private-loc-rib-label-peer-unicast-add-path-route",
        plain(
            label_loc,
            prefix(102, 1),
            0,
            &[65000],
            Some(70),
            add_best(Some(LABEL_VRF)),
        )?,
    );
    push(
        "private-loc-rib-label-peer-labeled-add-path-warning-route",
        route(
            label_loc,
            add_best(Some(LABEL_VRF)),
            diagnostic(LOCAL_LABEL)?,
        )?,
    );
    push(
        "peer-up-private-loc-rib-label-add-path-error",
        up(bad_loc, &[IPV4, LABEL], Some(LABEL), Some(BAD_LABEL_VRF), 0)?,
    );
    push(
        "private-loc-rib-label-peer-exact-no-label-error-route",
        route(
            bad_loc,
            add_best(Some(BAD_LABEL_VRF)),
            diagnostic(LOCAL_NO_LABEL)?,
        )?,
    );
    let global = || report(Some(GLOBAL), None, None);
    push(
        "public-loc-rib-no-add-path-after-private",
        plain(
            loc,
            Ipv4Addr::new(198, 51, 101, 0),
            0,
            &[65000],
            None,
            global(),
        )?,
    );
    push(
        "public-loc-rib-all-supported-tlvs-route",
        plain(
            loc,
            Ipv4Addr::new(198, 51, 102, 0),
            0,
            &[65000],
            None,
            Report {
                sequence: Some(9101),
                ..Default::default()
            },
        )?,
    );
    for i in 0..loc_count {
        push(
            &format!("loc-rib-route-{}", i + 1),
            plain(loc, prefix(30, i), 0, &[65000], None, global())?,
        );
    }
    for (name, peer, total) in [
        ("loc-rib", loc, loc_count + 2),
        ("private-loc-rib-add-path", private_loc, 1),
        ("route-lens-loc-rib", lens_loc, 4),
    ] {
        push(
            &format!("statistics-{name}"),
            statistics(&peer, &[IPV4], &[(counter::LOCAL, total)])?,
        );
    }
    push(
        "statistics-private-label-loc-rib",
        statistics(&label_loc, &[IPV4, LABEL], &[(counter::LOCAL, 1)])?,
    );
    for (name, peer, family, vrf) in [
        ("default-ipv4-unicast", loc, IPV4, GLOBAL),
        ("route-lens-ipv4-unicast", lens_loc, IPV4, LENS),
        ("private-ipv4-unicast", private_loc, IPV4, BLUE),
        (
            "private-label-peer-ipv4-unicast",
            label_loc,
            IPV4,
            LABEL_VRF,
        ),
        (
            "private-label-peer-labeled-unicast",
            label_loc,
            LABEL,
            LABEL_VRF,
        ),
        (
            "private-label-error-ipv4-unicast",
            bad_loc,
            IPV4,
            BAD_LABEL_VRF,
        ),
        (
            "private-label-error-labeled-unicast",
            bad_loc,
            LABEL,
            BAD_LABEL_VRF,
        ),
        ("default-evpn", loc, EVPN, "global-evpn"),
        ("private-evpn", evpn_loc, EVPN, EVPN_VRF),
    ] {
        push(
            &format!("eor-loc-rib-{name}"),
            route(peer, report(Some(vrf), None, None), eor(family)?)?,
        );
    }
    Ok(messages)
}

pub(super) fn history() -> Result<Messages> {
    let peer = frames::peer(doc(250), 64512, flags::POST_POLICY);
    let mut messages = vec![
        (
            "non-ip-lifecycle-initiation".into(),
            initiation(
                "netnexus-history-fixture",
                "NetNexus non-IP route lifecycle fixture",
            )?,
        ),
        (
            "non-ip-lifecycle-peer-up-post-policy-adj-rib-in".into(),
            up(peer, &[IPV4, EVPN, LINK_STATE, FLOW], None, None, 254)?,
        ),
    ];
    let mut send = |name: &str, packet| -> Result<()> {
        messages.push((
            format!("non-ip-lifecycle-{name}"),
            route(peer, Report::default(), packet)?,
        ));
        Ok(())
    };
    let network = |n| Ipv4Addr::new(198, 18, n, 0);
    let announce = |n, next, origin, pref: u16| {
        ipv4(
            &[network(n)],
            next,
            &[64512, origin],
            u32::from(pref),
            &[(64512, pref)],
            None,
        )
    };
    send("lifecycle-announce", announce(250, 241, 64520, 100)?)?;
    send("lifecycle-replace", announce(250, 242, 64530, 250)?)?;
    send("lifecycle-withdraw", withdraw(network(250))?)?;
    send("active-announce", announce(251, 243, 64540, 180)?)?;
    send("withdraw-noop", withdraw(network(252))?)?;
    for (family, packets) in [
        ("evpn", HISTORY_EVPN),
        ("bgp-ls", HISTORY_LINK),
        ("flowspec", HISTORY_FLOW),
    ] {
        for (action, packet) in ["announce", "replace", "withdraw"].into_iter().zip(packets) {
            send(&format!("{family}-{action}"), diagnostic(packet)?)?;
        }
    }
    for (name, family) in [
        ("ipv4", IPV4),
        ("evpn", EVPN),
        ("bgp-ls", LINK_STATE),
        ("flowspec", FLOW),
    ] {
        send(&format!("{name}-eor"), eor(family)?)?;
    }
    Ok(messages)
}

// Fixed UPDATE inputs for the 6PE, EVPN, Link State and intentionally
// inconsistent labeled-unicast sessions from scripts/mockBmpClient.js.
const SIX_PE_ROUTE: &str = concat!(
    "ffffffffffffffffffffffffffffffff003f020000002840010100800e210002041000000000000000000000ffffc000",
    "02fa005800191120010db800600000",
);
const LINK_ROUTE: &str = concat!(
    "ffffffffffffffffffffffffffffffff0068020000005140010100800e4a400447000000020041030000000000004e21",
    "01000010020000040000fdf1020300040a64000101010010020000040000fe55020300040ac80001010300040a0a0001",
    "010400040a0a0002",
);
const IN_LABEL: &str = concat!(
    "ffffffffffffffffffffffffffffffff0032020000001b40010100800e1400010404c00002fa0000000045300012d10a",
    "c902",
);
const IN_NO_LABEL: &str =
    "ffffffffffffffffffffffffffffffff002e020000001740010100800e1000010404c00002f9000000004c100ac9";
const EVPN_FIRST: &str = concat!(
    "ffffffffffffffffffffffffffffffff0055020000003e800e30001946040a0000010002250000fde800000001000102",
    "030405060708010000006530aabbccddee0120c000020b002710c01008030c000000000008",
);
const EVPN_SECOND: &str = concat!(
    "ffffffffffffffffffffffffffffffff0055020000003e800e30001946040a0000010002250000fde800000002000102",
    "030405060708020000006630aabbccddee0220c000020c002711c01008030c000000000008",
);
const EVPN_PRIVATE: &str = concat!(
    "ffffffffffffffffffffffffffffffff00590200000042800e34001946040a000001000000005802250000fde8000000",
    "03000102030405060708030000006730aabbccddee0320c000020d002712c01008030c000000000008",
);
const LOCAL_LABEL: &str = concat!(
    "ffffffffffffffffffffffffffffffff0032020000001b40010100800e1400010404000000000000000047300012e10a",
    "6602",
);
const LOCAL_NO_LABEL: &str =
    "ffffffffffffffffffffffffffffffff002e020000001740010100800e100001040400000000000000004d100a66";
const HISTORY_EVPN: [&str; 3] = [
concat!(
    "ffffffffffffffffffffffffffffffff0067020000005040010100800e30001946040a0000290002250000fde8000000",
    "29000102030405060708290000008d30aabbccddee2920c00002330028aac01008030c0000000000084005040000006e",
    "c00804fc00019a",
),
concat!(
    "ffffffffffffffffffffffffffffffff0067020000005040010100800e30001946040a00002a0002250000fde8000000",
    "29000102030405060708290000008d30aabbccddee2920c00002330028aac01008030c000000000008400504000000d2",
    "c00804fc0001a4",
),
concat!(
    "ffffffffffffffffffffffffffffffff0044020000002d800f2a00194602250000fde800000029000102030405060708",
    "290000008d30aabbccddee2920c00002330028aa",
),
];
const HISTORY_LINK: [&str; 3] = [
concat!(
    "ffffffffffffffffffffffffffffffff0076020000005f40010100800e4a4004470000000200410300000000000061a9",
    "01000010020000040000fdf1020300040a64000101010010020000040000fe55020300040ac80001010300040afa0001",
    "010400040afa000240050400000078c00804fc0001f5",
),
concat!(
    "ffffffffffffffffffffffffffffffff0076020000005f40010100800e4a4004470000000200410300000000000061a9",
    "01000010020000040000fdf1020300040a64000101010010020000040000fe55020300040ac80001010300040afa0001",
    "010400040afa0002400504000000dcc00804fc0001f6",
),
concat!(
    "ffffffffffffffffffffffffffffffff0062020000004b800f48400447000200410300000000000061a9010000100200",
    "00040000fdf1020300040a64000101010010020000040000fe55020300040ac80001010300040afa0001010400040afa",
    "0002",
),
];
const HISTORY_FLOW: [&str; 3] = [
concat!(
    "ffffffffffffffffffffffffffffffff003e020000002740010100800e1200018500000c0118c612fd038106059101bb",
    "40050400000082c00804fc000259",
),
concat!(
    "ffffffffffffffffffffffffffffffff003e020000002740010100800e1200018500000c0118c612fd038106059101bb",
    "400504000000e6c00804fc00025a",
),
"ffffffffffffffffffffffffffffffff002a0200000013800f100001850c0118c612fd038106059101bb",
];
