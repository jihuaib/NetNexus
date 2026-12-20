//! Common peer descriptors, BGP OPENs and route reports for both generators.
use anyhow::Result;
pub(super) use netnexus_bgp_codec::AddressFamily as Family;
use netnexus_bgp_codec::{self as bgp, add_path, afi, safi, BgpUpdate, Context, Open};
use netnexus_bmp_codec::{self as bmp, encode, peer_flags, peer_type, tlv_type, Peer};
use std::net::{IpAddr, Ipv4Addr};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) const VPNV4: Family = Family {
    afi: afi::IPV4,
    safi: safi::VPN_UNICAST,
};
pub(super) const VPNV6: Family = Family {
    afi: afi::IPV6,
    safi: safi::VPN_UNICAST,
};
pub(super) const LOCAL_AS: u16 = 65000;
pub(crate) const ROUTER_ID: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);
pub(crate) const GLOBAL: &str = "global";
const HOLD_SECONDS: u16 = 90;

pub(super) fn now() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as u32
}

pub(super) fn rd(id: u32) -> [u8; bgp::RD_LEN] {
    let [hi, lo] = LOCAL_AS.to_be_bytes();
    let [a, b, c, d] = id.to_be_bytes();
    [0, bgp::rd_type::TWO_OCTET_AS, hi, lo, a, b, c, d]
}

pub(crate) fn peer(address: Ipv4Addr, asn: u32, flags: u8) -> Peer {
    Peer {
        peer_type: peer_type::GLOBAL,
        raw_flags: flags,
        flags,
        distinguisher: [0; bgp::RD_LEN],
        address: address.into(),
        asn,
        bgp_identifier: address,
        timestamp_seconds: now(),
        timestamp_microseconds: 0,
    }
}

pub(crate) fn local(id: u32) -> Peer {
    Peer {
        peer_type: peer_type::LOC_RIB,
        bgp_identifier: ROUTER_ID,
        distinguisher: if id == 0 { [0; bgp::RD_LEN] } else { rd(id) },
        ..peer(
            Ipv4Addr::UNSPECIFIED,
            u32::from(LOCAL_AS),
            peer_flags::LOC_RIB_FILTERED,
        )
    }
}

fn open(
    router_id: Ipv4Addr,
    families: &[Family],
    add: Option<Family>,
    mode: u8,
) -> Result<Vec<u8>> {
    let mut caps = Vec::new();
    for &family in families {
        // Each ADD_PATH follows its own MP capability, before route refresh.
        let af = Open {
            families: vec![family],
            add_path: if add == Some(family) {
                vec![(family, mode)]
            } else {
                vec![]
            },
            ..Open::default()
        };
        caps.extend(af.capabilities()?);
    }
    let open = Open {
        router_id,
        asn: u32::from(LOCAL_AS),
        hold_time: HOLD_SECONDS,
        route_refresh: true,
        four_octet_asns: true,
        ..Open::default()
    };
    caps.extend(open.capabilities()?);
    open.encode_packed(LOCAL_AS, &caps)
}

pub(crate) fn peer_up(
    peer: &Peer,
    families: &[Family],
    add: Option<Family>,
    vrf: Option<&str>,
    local_address: Ipv4Addr,
    remote_port: u16,
) -> Result<Vec<u8>> {
    let (local_address, local_port, remote_port, remote_id) =
        if peer.peer_type == peer_type::LOC_RIB {
            (Ipv4Addr::UNSPECIFIED, 0, 0, ROUTER_ID)
        } else {
            let IpAddr::V4(address) = peer.address else {
                anyhow::bail!("expected IPv4 BMP peer")
            };
            (local_address, bgp::DEFAULT_PORT, remote_port, address)
        };
    encode::peer_up(
        peer,
        local_address.into(),
        local_port,
        remote_port,
        &open(peer.bgp_identifier, families, add, add_path::RECEIVE)?,
        &open(remote_id, families, add, add_path::SEND)?,
        vrf,
    )
}

pub(crate) fn eor(family: Family) -> Result<Vec<u8>> {
    let msg = BgpUpdate {
        eor: Some(family),
        ..Default::default()
    };
    bgp::encode_message(&bgp::Message::Update(msg), &Context::default())
}

pub(super) fn statistics(
    peer: &Peer,
    families: &[Family],
    counts: &[((u16, u16), u64)],
) -> Result<Vec<u8>> {
    let mut records = Vec::new();
    for &((total, per_family), value) in counts {
        records.push(encode::RibCount {
            kind: total,
            family: None,
            value: value * families.len() as u64,
        });
        records.extend(families.iter().map(|&family| encode::RibCount {
            kind: per_family,
            family: Some(family),
            value,
        }));
    }
    encode::statistics(peer, &records)
}

#[derive(Default)]
pub(crate) struct Report<'a> {
    pub vrf: Option<&'a str>,
    pub flags: Option<u8>,
    pub marking: Option<u32>,
    pub reason: Option<u16>,
    pub sequence: Option<u32>,
}

impl Report<'_> {
    pub fn encode(&self, peer: &Peer, update: &[u8]) -> Result<Vec<u8>> {
        let mut fields: Vec<(u16, u16, &[u8])> = Vec::new();
        if let Some(name) = self.vrf {
            fields.push((tlv_type::VRF_NAME, bmp::COMMON_TLV_INDEX, name.as_bytes()));
        }
        if let Some(flags) = self.flags.as_ref() {
            fields.push((
                tlv_type::EXTENDED_FLAGS,
                bmp::COMMON_TLV_INDEX,
                std::slice::from_ref(flags),
            ));
        }
        let sequence;
        if let Some(value) = self.sequence {
            // These fixed values belong to the diagnostic "all supported TLVs" example.
            const GROUP: u16 = bmp::GROUP_FLAG | 1;
            const REFERENCE_TIMESTAMP: [u8; 8] = [0x66, 0x82, 0x3c, 0x80, 0, 1, 0xe2, 0x40];
            const STATELESS: [u8; 12] = [
                bgp::capability::ADD_PATH,
                4,
                0,
                1,
                1,
                0,
                bgp::capability::FOUR_OCTET_ASN,
                4,
                0,
                0,
                0xfd,
                0xe8,
            ];
            sequence = value.to_be_bytes();
            fields.extend_from_slice(&[
                (tlv_type::SEQUENCE_NUMBER, 0, &sequence),
                (tlv_type::EXTENDED_FLAGS, 0, &[peer_flags::NONE]),
                (tlv_type::TIMESTAMP, 0, &REFERENCE_TIMESTAMP),
                (tlv_type::GROUP, GROUP, &[0, 1]),
                (tlv_type::VRF_NAME, 0, GLOBAL.as_bytes()),
                (tlv_type::STATELESS_PARSING, 0, &STATELESS),
                (
                    tlv_type::PATH_MARKING,
                    GROUP,
                    &[0, 0, 0, 10, 0, bmp::REASON_ROUTER_ID as u8],
                ),
            ]);
        }
        fields.push((tlv_type::BGP_MESSAGE, bmp::COMMON_TLV_INDEX, update));
        let mut marking;
        if let Some(status) = self.marking {
            marking = status.to_be_bytes().to_vec();
            if let Some(reason) = self.reason {
                marking.extend(reason.to_be_bytes());
            }
            fields.push((tlv_type::PATH_MARKING, bmp::COMMON_TLV_INDEX, &marking));
        }
        encode::route_monitoring(peer, &fields)
    }
}
