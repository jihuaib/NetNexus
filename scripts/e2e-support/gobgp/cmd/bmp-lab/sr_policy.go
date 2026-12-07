package main

import (
	"net/netip"

	"github.com/osrg/gobgp/v4/pkg/packet/bgp"
)

func srPolicyNLRI(rf bgp.Family, r route, routeTarget string) (bgp.NLRI, []bgp.PathAttributeInterface, error) {
	endpoint := r.Prefix.Addr()
	distinguisher := uint32(rf.Afi()) + r.Index
	nlri, err := bgp.NewSRPolicy(rf, uint32(64+endpoint.BitLen()), distinguisher, 100, endpoint.AsSlice())
	if err != nil {
		return nil, nil, err
	}
	rt, err := bgp.ParseRouteTarget(routeTarget)
	if err != nil {
		return nil, nil, err
	}
	tunnel := bgp.NewTunnelEncapTLV(bgp.TUNNEL_TYPE_SR_POLICY, []bgp.TunnelEncapSubTLVInterface{
		bgp.NewTunnelEncapSubTLVSRPreference(0, 100),
		srPolicySegmentList(distinguisher%2 == 1),
	})
	return nlri, []bgp.PathAttributeInterface{
		bgp.NewPathAttributeTunnelEncap([]*bgp.TunnelEncapTLV{tunnel}),
		bgp.NewPathAttributeExtendedCommunities([]bgp.ExtendedCommunityInterface{rt}),
	}, nil
}

func srPolicySegmentList(mpls bool) *bgp.TunnelEncapSubTLVSRSegmentList {
	var segments []bgp.TunnelEncapSubTLVInterface
	if mpls {
		for _, label := range []uint32{16001, 16002} {
			segments = append(segments, &bgp.SegmentTypeA{
				TunnelEncapSubTLV: bgp.TunnelEncapSubTLV{Type: bgp.EncapSubTLVType(bgp.TypeA), Length: 6},
				Label:             label<<12 | 255,
			})
		}
	} else {
		for _, sid := range []string{"2001:db8:73::1", "2001:db8:73::2"} {
			segments = append(segments, &bgp.SegmentTypeB{
				TunnelEncapSubTLV: bgp.TunnelEncapSubTLV{Type: bgp.EncapSubTLVType(bgp.TypeB), Length: 18},
				SID:               netip.MustParseAddr(sid).AsSlice(),
			})
		}
	}
	weight := &bgp.SegmentListWeight{
		TunnelEncapSubTLV: bgp.TunnelEncapSubTLV{Type: bgp.SegmentListSubTLVWeight, Length: 6},
		Weight:            1,
	}
	length := 1 + weight.Len() // Reserved byte followed by the weight and ordered segments.
	for _, segment := range segments {
		length += segment.Len()
	}
	return &bgp.TunnelEncapSubTLVSRSegmentList{
		TunnelEncapSubTLV: bgp.TunnelEncapSubTLV{Type: bgp.ENCAP_SUBTLV_TYPE_SRSEGMENT_LIST, Length: uint16(length)},
		Weight:            weight,
		Segments:          segments,
	}
}
