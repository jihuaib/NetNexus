use netnexus_wire::number;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct AddressFamily {
    pub afi: u16,
    pub safi: u8,
}

// Stable protocol identifiers used in the application's route and peer records.
const FAMILIES: &[(u16, u8, &str)] = &[
    (1, 1, "IPV4_UNC"),
    (2, 1, "IPV6_UNC"),
    (25, 70, "L2VPN_EVPN"),
    (1, 128, "VPNV4"),
    (2, 128, "VPNV6"),
    (1, 5, "IPV4_MVPN"),
    (2, 5, "IPV6_MVPN"),
    (1, 241, "IPV4_QP"),
    (2, 241, "IPV6_QP"),
    (1, 133, "IPV4_FLOWSPEC"),
    (2, 133, "IPV6_FLOWSPEC"),
    (1, 4, "IPV4_LABEL_UNICAST"),
    (2, 4, "IPV6_LABEL_UNICAST"),
    (16388, 71, "LINK_STATE"),
    (16388, 72, "LINK_STATE_VPN"),
    (1, 2, "IPV4_MULTICAST"),
    (2, 2, "IPV6_MULTICAST"),
    (2, 73, "IPV6_SR_POLICY"),
    (1, 73, "IPV4_SR_POLICY"),
    (1, 66, "IPV4_MDT"),
    (1, 81, "IPV4_UNREACHABILITY"),
    (2, 81, "IPV6_UNREACHABILITY"),
];

impl Default for AddressFamily {
    fn default() -> Self {
        Self::IPV4_UNICAST
    }
}

impl AddressFamily {
    pub const IPV4_UNICAST: Self = Self { afi: 1, safi: 1 };
    pub const IPV6_UNICAST: Self = Self { afi: 2, safi: 1 };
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
    pub(crate) fn with_reserved(self) -> [u8; 4] {
        let [a, b] = self.afi.to_be_bytes();
        [a, b, 0, self.safi]
    }
    pub(crate) fn bytes(self) -> [u8; 3] {
        let [a, b] = self.afi.to_be_bytes();
        [a, b, self.safi]
    }
    pub(crate) fn read(input: &mut &[u8]) -> std::io::Result<Self> {
        let [a, b, safi] = number(input)?;
        Ok(Self {
            afi: u16::from_be_bytes([a, b]),
            safi,
        })
    }
}
