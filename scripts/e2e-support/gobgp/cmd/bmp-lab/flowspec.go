package main

import (
	"net/netip"

	"github.com/osrg/gobgp/v4/pkg/apiutil"
	"github.com/osrg/gobgp/v4/pkg/packet/bgp"
)

func flowSpecPath(rf bgp.Family, prefix netip.Prefix) (*apiutil.Path, error) {
	rules, err := bgp.ParseFlowSpecComponents(rf, "destination "+prefix.String()+" protocol tcp destination-port 443")
	if err != nil {
		return nil, err
	}
	nlri, err := bgp.NewFlowSpecUnicast(rf, rules)
	if err != nil {
		return nil, err
	}
	reach, err := bgp.NewPathAttributeMpReachNLRI(rf, []bgp.PathNLRI{{NLRI: nlri}})
	if err != nil {
		return nil, err
	}
	actions := bgp.NewPathAttributeExtendedCommunities([]bgp.ExtendedCommunityInterface{
		bgp.NewTrafficRateExtended(0, 1_000_000),
	})
	return &apiutil.Path{
		Family: rf, Nlri: nlri, Attrs: []bgp.PathAttributeInterface{bgp.NewPathAttributeOrigin(0), actions, reach},
	}, nil
}
