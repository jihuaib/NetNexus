use crate::{afi, safi};
use netnexus_wire::number;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct AddressFamily {
    pub afi: u16,
    pub safi: u8,
}

// Stable protocol identifiers used in the application's route and peer records.
const FAMILIES: &[(u16, u8, &str)] = &[
    (afi::IPV4, safi::UNICAST, "IPV4_UNC"),
    (afi::IPV6, safi::UNICAST, "IPV6_UNC"),
    (afi::L2VPN, safi::EVPN, "L2VPN_EVPN"),
    (afi::IPV4, safi::VPN_UNICAST, "VPNV4"),
    (afi::IPV6, safi::VPN_UNICAST, "VPNV6"),
    (afi::IPV4, safi::MVPN, "IPV4_MVPN"),
    (afi::IPV6, safi::MVPN, "IPV6_MVPN"),
    (afi::IPV4, safi::QP, "IPV4_QP"),
    (afi::IPV6, safi::QP, "IPV6_QP"),
    (afi::IPV4, safi::FLOWSPEC, "IPV4_FLOWSPEC"),
    (afi::IPV6, safi::FLOWSPEC, "IPV6_FLOWSPEC"),
    (afi::IPV4, safi::LABELED_UNICAST, "IPV4_LABEL_UNICAST"),
    (afi::IPV6, safi::LABELED_UNICAST, "IPV6_LABEL_UNICAST"),
    (afi::LINK_STATE, safi::LINK_STATE, "LINK_STATE"),
    (afi::LINK_STATE, safi::LINK_STATE_VPN, "LINK_STATE_VPN"),
    (afi::IPV4, safi::MULTICAST, "IPV4_MULTICAST"),
    (afi::IPV6, safi::MULTICAST, "IPV6_MULTICAST"),
    (afi::IPV6, safi::SR_POLICY, "IPV6_SR_POLICY"),
    (afi::IPV4, safi::SR_POLICY, "IPV4_SR_POLICY"),
    (afi::IPV4, safi::MDT, "IPV4_MDT"),
    (afi::IPV4, safi::UNREACHABILITY, "IPV4_UNREACHABILITY"),
    (afi::IPV6, safi::UNREACHABILITY, "IPV6_UNREACHABILITY"),
];

impl Default for AddressFamily {
    fn default() -> Self {
        Self::IPV4_UNICAST
    }
}

impl AddressFamily {
    pub const IPV4_UNICAST: Self = Self {
        afi: afi::IPV4,
        safi: safi::UNICAST,
    };
    pub const IPV6_UNICAST: Self = Self {
        afi: afi::IPV6,
        safi: safi::UNICAST,
    };
    pub fn app_id(self) -> u8 {
        FAMILIES
            .iter()
            .position(|&(afi, safi, _)| afi == self.afi && safi == self.safi)
            .map_or(0, |i| (i + 1) as u8)
    }
    pub fn from_app_id(id: u8) -> Option<Self> {
        FAMILIES
            .get(usize::from(id.checked_sub(1)?))
            .map(|&(afi, safi, _)| Self { afi, safi })
    }
    pub fn name(self) -> &'static str {
        FAMILIES
            .iter()
            .find(|&&(afi, safi, _)| afi == self.afi && safi == self.safi)
            .map_or("UNKNOWN", |&(_, _, name)| name)
    }
    pub(crate) fn with_reserved(self) -> [u8; crate::AFI_RESERVED_SAFI_LEN] {
        let [a, b] = self.afi.to_be_bytes();
        [a, b, 0, self.safi]
    }
    pub(crate) fn bytes(self) -> [u8; crate::AFI_SAFI_LEN] {
        let [a, b] = self.afi.to_be_bytes();
        [a, b, self.safi]
    }
    pub fn read(input: &mut &[u8]) -> std::io::Result<Self> {
        let [a, b, safi] = number(input)?;
        Ok(Self {
            afi: u16::from_be_bytes([a, b]),
            safi,
        })
    }
}
