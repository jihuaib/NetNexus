//! Lazy, single-line descriptions shared by live speakers and BMP collectors.
//! Only format typed protocol fields. Opaque payloads are described by size.
mod extensions;
mod names;
pub use names::*;

use crate::{
    capability, segment, AddressFamily, Attributes, BgpUpdate, ExtendedCommunity, Message, Nlri,
    Open, Origin,
};
use std::fmt::{from_fn, Display};

/// Render a decoded packet, including attributes normalized away by routing.
pub fn packet<'a>(msg: &'a Message, frame: &'a [u8]) -> impl Display + 'a {
    from_fn(move |f| match msg {
        Message::Update(u) => update_packet(u, frame).fmt(f),
        _ => message(msg).fmt(f),
    })
}

pub fn update_packet<'a>(u: &'a BgpUpdate, frame: &'a [u8]) -> impl Display + 'a {
    from_fn(move |f| {
        update(u).fmt(f)?;
        if let Some(body) = frame.get(crate::HEADER_LEN..) {
            extensions::wire_attributes(f, u, body)?;
        }
        Ok(())
    })
}

pub fn message(msg: &Message) -> impl Display + '_ {
    from_fn(move |f| match msg {
        Message::Open(o) => open(o).fmt(f),
        Message::Update(u) => update(u).fmt(f),
        Message::Keepalive => f.write_str("BGP KEEPALIVE"),
        Message::RouteRefresh(af) => write!(f, "BGP ROUTE-REFRESH family={}", family(af)),
        Message::Notification {
            code,
            subcode,
            data,
        } => write!(
            f,
            "BGP NOTIFICATION code={code} subcode={subcode} reason={} data_len={}",
            notification(*code, *subcode),
            data.len()
        ),
    })
}

pub fn family(af: &AddressFamily) -> impl Display + '_ {
    from_fn(move |f| write!(f, "{}({}/{})", af.name(), af.afi, af.safi))
}

fn list<T: Display>(
    items: impl Iterator<Item = T> + Clone,
    separator: &'static str,
) -> impl Display {
    from_fn(move |f| {
        for (index, item) in items.clone().enumerate() {
            if index > 0 {
                f.write_str(separator)?;
            }
            item.fmt(f)?;
        }
        Ok(())
    })
}

pub fn open(o: &Open) -> impl Display + '_ {
    from_fn(move |f| {
        write!(f, "BGP OPEN version=4 asn={} hold_time={} router_id={} families=[{}] four_octet_asns={} route_refresh={}",
            o.asn, o.hold_time, o.router_id, list(o.families.iter().map(family), ","),
            o.four_octet_asns, o.route_refresh)?;
        if let Some(role) = o.role {
            write!(f, " role={}({role})", role_name(role))?;
        }
        for (af, mode) in &o.add_path {
            write!(f, " ADD-PATH={}:{}", family(af), direction(*mode))?;
        }
        for (af, hop) in &o.extended_next_hop {
            write!(f, " extended_next_hop={} next_hop_afi={hop}", family(af))?;
        }
        for cap in &o.unknown {
            if let (capability::ENHANCED_UNREACHABILITY, [flags]) = (cap.code, cap.value.as_slice())
            {
                write!(
                    f,
                    " Enhanced Unreachability(code={},aggregation={})",
                    cap.code,
                    flags & capability::AGGREGATION != 0
                )?;
                continue;
            }
            let name = match cap.code {
                capability::EXTENDED_MESSAGE => "Extended Message",
                capability::GRACEFUL_RESTART => "Graceful Restart",
                capability::ENHANCED_ROUTE_REFRESH => "Enhanced Route Refresh",
                capability::LONG_LIVED_GRACEFUL_RESTART => "Long-Lived Graceful Restart",
                capability::FQDN => "FQDN",
                _ => "Unknown",
            };
            write!(
                f,
                " capability={name}(code={},len={})",
                cap.code,
                cap.value.len()
            )?;
        }
        Ok(())
    })
}

pub fn update(u: &BgpUpdate) -> impl Display + '_ {
    from_fn(move |f| {
        write!(
            f,
            "BGP UPDATE announced={} withdrawn={}",
            u.announced.len(),
            u.withdrawn.len()
        )?;
        if let Some(af) = &u.eor {
            write!(f, " End-of-RIB (EOR) family={}", family(af))?;
        }
        if u.mp_reach {
            f.write_str(" MP_REACH_NLRI")?;
            if let Some(hop) = u.mp_next_hop {
                write!(f, " mp_next_hop={hop}")?;
            }
        }
        if u.withdrawn
            .iter()
            .map(|n| n.family)
            .chain(u.eor)
            .any(|af| af != AddressFamily::IPV4_UNICAST)
        {
            f.write_str(" MP_UNREACH_NLRI")?;
        }
        if !u.withdrawn.is_empty() {
            write!(
                f,
                " withdrawals=[{}]",
                list(u.withdrawn.iter().map(nlri), ", ")
            )?;
        }
        if !u.announced.is_empty() {
            write!(f, " routes=[{}]", list(u.announced.iter().map(nlri), ", "))?;
        }
        attributes(&u.attributes).fmt(f)
    })
}

pub fn nlri(n: &Nlri) -> impl Display + '_ {
    from_fn(move |f| {
        write!(f, "{} ", family(&n.family))?;
        if let Some((ip, bits)) = n.prefix {
            write!(f, "{ip}/{bits}")?;
        } else if let Some(text) = n.structured_prefix(false) {
            f.write_str(&text)?;
        } else {
            write!(f, "opaque_len={}", n.raw.len())?;
        }
        if let Some(id) = n.path_id {
            write!(f, " path_id={id}")?;
        }
        if let Some(rd) = n.rd {
            if let Ok((rd, _)) = crate::distinguisher(&mut rd.as_slice()) {
                write!(f, " rd={rd}")?;
            }
        }
        if !n.labels.is_empty() {
            write!(f, " labels=[{}]", list(n.labels.iter(), ","))?;
        }
        Ok(())
    })
}

pub fn as_path(a: &Attributes) -> impl Display + '_ {
    from_fn(move |f| {
        if a.segments.is_empty() {
            return list(a.as_path.iter(), " ").fmt(f);
        }
        for (index, segment) in a.segments.iter().enumerate() {
            if index > 0 {
                f.write_str(" ")?;
            }
            let (start, separator, end) = match segment.kind {
                segment::SET => ("{", ",", "}"),
                segment::CONFED_SEQUENCE => ("(", " ", ")"),
                segment::CONFED_SET => ("[", ",", "]"),
                _ => ("", " ", ""),
            };
            write!(f, "{start}{}{end}", list(segment.asns.iter(), separator))?;
        }
        Ok(())
    })
}

pub fn attributes(a: &Attributes) -> impl Display + '_ {
    from_fn(move |f| {
        if let Some(origin) = a.origin {
            let name = match origin {
                Origin::Igp => "IGP",
                Origin::Egp => "EGP",
                Origin::Incomplete => "INCOMPLETE",
            };
            write!(f, " ORIGIN={name}")?;
        }
        if a.origin.is_some() || !a.segments.is_empty() || !a.as_path.is_empty() {
            write!(f, " AS_PATH=[{}]", as_path(a))?;
        }
        if let Some(hop) = a.next_hop {
            write!(f, " NEXT_HOP={hop}")?;
        }
        if let Some(local) = a.link_local {
            write!(f, " link_local={local}")?;
        }
        if let Some(med) = a.med {
            write!(f, " MED={med}")?;
        }
        if let Some(pref) = a.local_pref {
            write!(f, " LOCAL_PREF={pref}")?;
        }
        if a.atomic_aggregate {
            f.write_str(" ATOMIC_AGGREGATE")?;
        }
        if let Some((asn, ip)) = a.aggregator {
            write!(f, " AGGREGATOR=AS{asn},{ip}")?;
        }
        if let Some(id) = a.originator_id {
            write!(f, " ORIGINATOR_ID={id}")?;
        }
        if !a.cluster_list.is_empty() {
            write!(f, " CLUSTER_LIST=[{}]", list(a.cluster_list.iter(), ","))?;
        }
        if !a.communities.is_empty() {
            f.write_str(" COMMUNITY=[")?;
            for (index, &v) in a.communities.iter().enumerate() {
                if index > 0 {
                    f.write_str(" ")?;
                }
                write!(f, "{}:{}", v >> u16::BITS, v & u32::from(u16::MAX))?;
                if let Some(name) = standard_community(v) {
                    write!(f, "({name})")?;
                }
            }
            f.write_str("]")?;
        }
        if !a.extended_communities.is_empty() {
            f.write_str(" EXTENDED_COMMUNITIES=[")?;
            for (index, &raw) in a.extended_communities.iter().enumerate() {
                if index > 0 {
                    f.write_str(" ")?;
                }
                match ExtendedCommunity::from(raw) {
                    ExtendedCommunity::Target {
                        kind,
                        administrator,
                        local,
                    } => write!(f, "{kind:?}={administrator}:{local}")?,
                    ExtendedCommunity::Unknown => write!(f, "Unknown({}/{})", raw[0], raw[1])?,
                    typed => write!(f, "{typed:?}")?,
                }
            }
            f.write_str("]")?;
        }
        if !a.large_communities.is_empty() {
            f.write_str(" LARGE_COMMUNITIES=[")?;
            for (index, [global, first, second]) in a.large_communities.iter().enumerate() {
                if index > 0 {
                    f.write_str(" ")?;
                }
                write!(f, "{global}:{first}:{second}")?;
            }
            f.write_str("]")?;
        }
        for attr in &a.unknown {
            extensions::extra_attribute(f, attr)?;
        }
        Ok(())
    })
}

/// Mirrored data may contain multiple messages, malformed frames or a partial
/// packet. Inspect only the headers and never assume a negotiated wire context.
pub fn headers(bytes: &[u8]) -> impl Display + '_ {
    from_fn(move |f| {
        let mut rest = bytes;
        // A mirror is bounded by its enclosing 16-bit BMP TLV length.
        // Each valid header advances by at least HEADER_LEN.
        loop {
            if rest.len() < bytes.len() {
                f.write_str(", ")?;
            }
            let len = match crate::monitored_frame_length(rest) {
                Ok(len) => len,
                Err(error) => return write!(f, "invalid BGP header ({error})"),
            };
            let name = match rest[crate::TYPE_OFFSET] {
                crate::message::OPEN => "OPEN",
                crate::message::UPDATE => "UPDATE",
                crate::message::NOTIFICATION => "NOTIFICATION",
                crate::message::KEEPALIVE => "KEEPALIVE",
                crate::message::ROUTE_REFRESH => "ROUTE-REFRESH",
                _ => "Unknown",
            };
            write!(f, "BGP {name} length={len}")?;
            let Some(tail) = rest.get(len..) else {
                return write!(f, " truncated available={}", rest.len());
            };
            if tail.is_empty() {
                return Ok(());
            }
            rest = tail;
        }
    })
}
