package main

import (
	"fmt"
	"net/netip"
	"sort"

	"github.com/osrg/gobgp/v4/pkg/packet/bgp"
)

func linkStateRoute(r route) (bgp.NLRI, bgp.PathAttributeInterface, error) {
	// Each routing domain contributes a node, a link and its IPv4/IPv6 reachability.
	domain := r.Index/4 + 1
	nodeDescriptor := func(kind bgp.LsTLVType, block byte) bgp.LsTLVNodeDescriptor {
		id := netip.AddrFrom4([4]byte{10, block, byte(domain >> 8), byte(domain)})
		return bgp.NewLsTLVNodeDescriptor(&bgp.LsNodeDescriptor{BGPLsID: domain, IGPRouterID: id.String()}, kind)
	}
	local := nodeDescriptor(bgp.LS_TLV_LOCAL_NODE_DESC, 250)
	kind := bgp.LsNLRIType(r.Index%4 + 1)
	header := bgp.LsNLRI{
		NLRIType: kind, ProtocolID: bgp.LS_PROTOCOL_OSPF_V2, Identifier: uint64(domain),
		Length: uint16(9 + local.Len()), // Protocol-ID, Identifier and Local Node Descriptors
	}
	metric := 10 + domain
	var body bgp.LsNLRIInterface
	var attr bgp.LsTLVInterface
	switch kind {
	case bgp.LS_NLRI_TYPE_NODE:
		body = &bgp.LsNodeNLRI{LsNLRI: header, LocalNodeDesc: &local}
		name := fmt.Sprintf("lab-node-%d", domain)
		attr = bgp.NewLsTLVNodeName(&name)
	case bgp.LS_NLRI_TYPE_LINK:
		remote := nodeDescriptor(bgp.LS_TLV_REMOTE_NODE_DESC, 251)
		localID, remoteID := 2*domain, 2*domain+1
		link := bgp.NewLsLinkTLVs(&bgp.LsLinkDescriptor{LinkLocalID: &localID, LinkRemoteID: &remoteID})
		header.Length += uint16(remote.Len() + link[0].Len())
		body = &bgp.LsLinkNLRI{LsNLRI: header, LocalNodeDesc: &local, RemoteNodeDesc: &remote, LinkDesc: link}
		attr = bgp.NewLsTLVTEDefaultMetric(&metric)
	case bgp.LS_NLRI_TYPE_PREFIX_IPV4, bgp.LS_NLRI_TYPE_PREFIX_IPV6:
		if !r.Prefix.IsValid() || r.Prefix.Addr().Is4() != (kind == bgp.LS_NLRI_TYPE_PREFIX_IPV4) {
			return nil, nil, fmt.Errorf("invalid BGP-LS prefix %v for NLRI type %d", r.Prefix, kind)
		}
		prefix := bgp.NewLsPrefixTLVs(&bgp.LsPrefixDescriptor{
			OSPFRouteType: bgp.LS_OSPF_ROUTE_TYPE_INTRA_AREA, IPReachability: []netip.Prefix{r.Prefix},
		})
		// GoBGP constructs Reachability (265) before OSPF Route Type (264).
		sort.Slice(prefix, func(i, j int) bool { return prefix[i].GetLsTLV().Type < prefix[j].GetLsTLV().Type })
		for _, tlv := range prefix {
			header.Length += uint16(tlv.Len())
		}
		if kind == bgp.LS_NLRI_TYPE_PREFIX_IPV4 {
			body = &bgp.LsPrefixV4NLRI{LsNLRI: header, LocalNodeDesc: &local, PrefixDesc: prefix}
		} else {
			header.ProtocolID = bgp.LS_PROTOCOL_OSPF_V3
			body = &bgp.LsPrefixV6NLRI{LsNLRI: header, LocalNodeDesc: &local, PrefixDesc: prefix}
		}
		attr = bgp.NewLsTLVPrefixMetric(&metric)
	}
	return &bgp.LsAddrPrefix{Type: kind, Length: header.Length, NLRI: body}, &bgp.PathAttributeLs{
		PathAttribute: bgp.PathAttribute{
			Type: bgp.BGP_ATTR_TYPE_LS, Flags: bgp.PathAttrFlags[bgp.BGP_ATTR_TYPE_LS], Length: uint16(attr.Len()),
		},
		TLVs: []bgp.LsTLVInterface{attr},
	}, nil
}
