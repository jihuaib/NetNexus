// The peer speaks BGP through GoBGP's TCP state machine and reports the routes
// GoBGP accepted into its global RIB. Standard input requests a snapshot by AFI.
package main

import (
	"bufio"
	"context"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"flag"
	"fmt"
	"net"
	"os"
	"strconv"
	"sync"
	"time"

	"github.com/osrg/gobgp/v4/api"
	"github.com/osrg/gobgp/v4/pkg/apiutil"
	"github.com/osrg/gobgp/v4/pkg/packet/bgp"
	"github.com/osrg/gobgp/v4/pkg/server"
)

type route struct {
	Distinguisher uint32  `json:"distinguisher"`
	Color         uint32  `json:"color"`
	Endpoint      string  `json:"endpoint"`
	NextHop       string  `json:"nextHop"`
	Preference    *uint32 `json:"preference,omitempty"`
	BindingSID    any     `json:"bindingSid,omitempty"`
	BindingSIDRaw string  `json:"bindingSidRaw,omitempty"`
	Weight        *uint32 `json:"weight,omitempty"`
	Segments      []any   `json:"segments"`
}

func (r *route) readTunnel(tunnel *bgp.TunnelEncapTLV) {
	if tunnel.Type != bgp.TUNNEL_TYPE_SR_POLICY {
		return
	}
	for _, sub := range tunnel.Value {
		switch v := sub.(type) {
		case *bgp.TunnelEncapSubTLVSRPreference:
			r.Preference = &v.Preference
		case *bgp.TunnelEncapSubTLVSRBSID:
			if v.BSID.Len() == 4 {
				r.BindingSID = binary.BigEndian.Uint32(v.BSID.Value) >> 12
			}
		case *bgp.TunnelEncapSubTLVUnknown:
			// GoBGP v4.12.0 retains RFC 9830's SRv6 Binding SID as an
			// opaque sub-TLV in its RIB. Return its bytes for exact comparison.
			if v.Type == 20 {
				r.BindingSIDRaw = hex.EncodeToString(v.Value)
			}
		case *bgp.TunnelEncapSubTLVSRSegmentList:
			if v.Weight != nil {
				r.Weight = &v.Weight.Weight
			}
			for _, segment := range v.Segments {
				switch s := segment.(type) {
				case *bgp.SegmentTypeA:
					r.Segments = append(r.Segments, s.Label>>12)
				case *bgp.SegmentTypeB:
					r.Segments = append(r.Segments, net.IP(s.SID).String())
				}
			}
		}
	}
}

func readRoute(nlri *bgp.SRPolicyNLRI, path *apiutil.Path) route {
	r := route{Distinguisher: nlri.Distinguisher, Color: nlri.Color, Endpoint: net.IP(nlri.Endpoint).String()}
	for _, attr := range path.Attrs {
		switch a := attr.(type) {
		case *bgp.PathAttributeMpReachNLRI:
			r.NextHop = a.Nexthop.String()
		case *bgp.PathAttributeTunnelEncap:
			for _, tunnel := range a.Value {
				r.readTunnel(tunnel)
			}
		}
	}
	return r
}

type counters struct {
	Updates     int `json:"updates"`
	Withdrawals int `json:"withdrawals"`
}

func run() error {
	port := flag.Uint("port", 0, "NetNexus loopback BGP port")
	localAS := flag.Uint("local-as", 65002, "GoBGP ASN")
	peerAS := flag.Uint("peer-as", 65001, "NetNexus ASN")
	routerID := flag.String("router-id", "192.0.2.2", "GoBGP router ID")
	flag.Parse()
	if *port == 0 || *port > 65535 {
		return fmt.Errorf("expected a loopback TCP port, got %d", *port)
	}

	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	s := server.NewBgpServer()
	go s.Serve()
	if err := s.StartBgp(ctx, &api.StartBgpRequest{Global: &api.Global{
		Asn: uint32(*localAS), RouterId: *routerID, ListenPort: -1,
	}}); err != nil {
		return err
	}
	defer s.Stop()

	// Count each received NLRI before import policy. Only a real MP_UNREACH
	// counts as a withdrawal here, even when the best path changes.
	var mu sync.Mutex
	counts := make(map[bgp.Family]counters)
	err := s.WatchEvent(ctx, server.WatchEventMessageCallbacks{
		OnPathUpdate: func(paths []*apiutil.Path, _ time.Time) {
			mu.Lock()
			defer mu.Unlock()
			for _, path := range paths {
				if _, ok := path.Nlri.(*bgp.SRPolicyNLRI); !ok {
					continue
				}
				count := counts[path.Family]
				if path.Withdrawal {
					count.Withdrawals++
				} else {
					count.Updates++
				}
				counts[path.Family] = count
			}
		},
	}, server.WatchUpdate(false, "127.0.0.1", ""))
	if err != nil {
		return err
	}
	peer := &api.Peer{
		Conf:      &api.PeerConf{NeighborAddress: "127.0.0.1", PeerAsn: uint32(*peerAS)},
		Transport: &api.Transport{RemotePort: uint32(*port)},
		Timers:    &api.Timers{Config: &api.TimersConfig{ConnectRetry: 1, IdleHoldTimeAfterReset: 1}},
	}
	for _, afi := range []api.Family_Afi{api.Family_AFI_IP, api.Family_AFI_IP6} {
		peer.AfiSafis = append(peer.AfiSafis, &api.AfiSafi{Config: &api.AfiSafiConfig{
			Family: &api.Family{Afi: afi, Safi: api.Family_SAFI_SR_POLICY}, Enabled: true,
		}})
	}
	if err := s.AddPeer(ctx, &api.AddPeerRequest{Peer: peer}); err != nil {
		return err
	}

	output := json.NewEncoder(os.Stdout)
	if err := output.Encode("ready"); err != nil {
		return err
	}
	input := bufio.NewScanner(os.Stdin)
	for input.Scan() {
		afi, err := strconv.Atoi(input.Text())
		if err != nil || (afi != 1 && afi != 2) {
			return fmt.Errorf("unsupported AFI %q", input.Text())
		}
		family := bgp.NewFamily(uint16(afi), bgp.SAFI_SRPOLICY)
		routes := []route{}
		err = s.ListPath(apiutil.ListPathRequest{TableType: api.TableType_TABLE_TYPE_GLOBAL, Family: family},
			func(prefix bgp.NLRI, paths []*apiutil.Path) {
				for _, path := range paths {
					routes = append(routes, readRoute(prefix.(*bgp.SRPolicyNLRI), path))
				}
			})
		if err != nil {
			return err
		}
		mu.Lock()
		c := counts[family]
		mu.Unlock()
		err = output.Encode(struct {
			counters
			Routes []route `json:"routes"`
		}{c, routes})
		if err != nil {
			return err
		}
	}
	return input.Err()
}

func main() {
	if err := run(); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}
