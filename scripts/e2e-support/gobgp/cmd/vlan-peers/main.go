// One active eBGP speaker across the VLAN lab's 10.77.i.0/30 links.
package main

import (
	"bufio"
	"context"
	"encoding/json"
	"flag"
	"fmt"
	"os"
	"strings"

	"github.com/osrg/gobgp/v4/api"
	"github.com/osrg/gobgp/v4/pkg/apiutil"
	"github.com/osrg/gobgp/v4/pkg/packet/bgp"
	"github.com/osrg/gobgp/v4/pkg/server"
)

type route struct {
	Prefix  string `json:"prefix"`
	ASPath  string `json:"asPath"`
	NextHop string `json:"nextHop"`
}

type peerSnapshot struct {
	Local    string  `json:"local"`
	Peer     string  `json:"peer"`
	State    string  `json:"state"`
	Received uint64  `json:"received"`
	Accepted uint64  `json:"accepted"`
	Routes   []route `json:"routes"`
}

func snapshot(ctx context.Context, s *server.BgpServer) ([]peerSnapshot, error) {
	rows := []peerSnapshot{}
	err := s.ListPeer(ctx, &api.ListPeerRequest{}, func(p *api.Peer) {
		row := peerSnapshot{
			Local:  p.GetTransport().GetLocalAddress(),
			Peer:   p.GetConf().GetNeighborAddress(),
			State:  strings.TrimPrefix(p.GetState().GetSessionState().String(), "SESSION_STATE_"),
			Routes: []route{},
		}
		for _, af := range p.GetAfiSafis() {
			family := af.GetConfig().GetFamily()
			if family.GetAfi() == api.Family_AFI_IP && family.GetSafi() == api.Family_SAFI_UNICAST {
				row.Received = af.GetState().GetReceived()
				row.Accepted = af.GetState().GetAccepted()
			}
		}
		rows = append(rows, row)
	})
	if err != nil {
		return nil, err
	}
	// Identical prefixes arrive on every VLAN. Query each neighbor's Adj-RIB-In separately.
	for i := range rows {
		row := &rows[i]
		if row.State != "ESTABLISHED" {
			continue
		}
		err := s.ListPath(apiutil.ListPathRequest{
			TableType: api.TableType_TABLE_TYPE_ADJ_IN, Name: row.Peer, Family: bgp.RF_IPv4_UC,
		}, func(prefix bgp.NLRI, paths []*apiutil.Path) {
			for _, path := range paths {
				r := route{Prefix: prefix.String()}
				for _, attr := range path.Attrs {
					switch a := attr.(type) {
					case *bgp.PathAttributeAsPath:
						r.ASPath = bgp.AsPathString(a)
					case *bgp.PathAttributeNextHop:
						r.NextHop = a.Value.String()
					case *bgp.PathAttributeMpReachNLRI:
						r.NextHop = a.Nexthop.String()
					}
				}
				row.Routes = append(row.Routes, r)
			}
		})
		if err != nil {
			return nil, fmt.Errorf("Adj-RIB-In for %s: %w", row.Peer, err)
		}
	}
	return rows, nil
}

func run() error {
	port := flag.Uint("port", 179, "NetNexus BGP port")
	peers := flag.Int("peers", 10, "number of VLAN links")
	flag.Parse()
	if *port == 0 || *port > 65535 || *peers < 1 || *peers > 255 {
		return fmt.Errorf("invalid TCP port %d or peer count %d", *port, *peers)
	}
	ctx := context.Background()
	s := server.NewBgpServer()
	go s.Serve()
	if err := s.StartBgp(ctx, &api.StartBgpRequest{Global: &api.Global{
		Asn: 65002, RouterId: "192.0.2.2", ListenPort: -1,
	}}); err != nil {
		return err
	}
	defer s.Stop()
	for i := 1; i <= *peers; i++ {
		if err := s.AddPeer(ctx, &api.AddPeerRequest{Peer: &api.Peer{
			Conf:      &api.PeerConf{NeighborAddress: fmt.Sprintf("10.77.%d.1", i), PeerAsn: 65001},
			Transport: &api.Transport{LocalAddress: fmt.Sprintf("10.77.%d.2", i), RemotePort: uint32(*port)},
			Timers:    &api.Timers{Config: &api.TimersConfig{ConnectRetry: 1, IdleHoldTimeAfterReset: 1}},
			AfiSafis: []*api.AfiSafi{{Config: &api.AfiSafiConfig{
				Family: &api.Family{Afi: api.Family_AFI_IP, Safi: api.Family_SAFI_UNICAST}, Enabled: true,
			}}},
		}}); err != nil {
			return err
		}
	}

	output := json.NewEncoder(os.Stdout)
	if err := output.Encode("ready"); err != nil {
		return err
	}
	input := bufio.NewScanner(os.Stdin)
	for input.Scan() {
		if input.Text() != "snapshot" {
			return fmt.Errorf("unknown request %q", input.Text())
		}
		rows, err := snapshot(ctx, s)
		if err != nil {
			return err
		}
		if err := output.Encode(rows); err != nil {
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
