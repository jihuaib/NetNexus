// A loopback iBGP receiver that exposes its native RIB to the renderer tests.
package main

import (
	"bufio"
	"context"
	"encoding/json"
	"flag"
	"fmt"
	"os"

	"github.com/osrg/gobgp/v4/api"
	"github.com/osrg/gobgp/v4/pkg/apiutil"
	"github.com/osrg/gobgp/v4/pkg/packet/bgp"
	"github.com/osrg/gobgp/v4/pkg/server"
)

type route struct {
	Prefix string   `json:"prefix"`
	ASPath string   `json:"asPath"`
	Labels []uint32 `json:"labels,omitempty"`
}

func readRoutes(s *server.BgpServer, family bgp.Family) ([]route, error) {
	routes := []route{}
	err := s.ListPath(apiutil.ListPathRequest{TableType: api.TableType_TABLE_TYPE_GLOBAL, Family: family},
		func(prefix bgp.NLRI, paths []*apiutil.Path) {
			for _, path := range paths {
				r := route{Prefix: prefix.String()}
				if labeled, ok := path.Nlri.(*bgp.LabeledIPAddrPrefix); ok {
					r.Labels = labeled.Labels.Labels
				}
				for _, attr := range path.Attrs {
					if asPath, ok := attr.(*bgp.PathAttributeAsPath); ok {
						r.ASPath = bgp.AsPathString(asPath)
					}
				}
				routes = append(routes, r)
			}
		})
	return routes, err
}

func run() error {
	port := flag.Uint("port", 0, "NetNexus loopback BGP port")
	asn := flag.Uint("asn", 65000, "shared iBGP ASN")
	afi := flag.Uint("afi", 1, "negotiated AFI")
	safi := flag.Uint("safi", 1, "negotiated SAFI")
	flag.Parse()
	if *port == 0 || *port > 65535 {
		return fmt.Errorf("invalid loopback TCP port %d", *port)
	}
	family := bgp.NewFamily(uint16(*afi), uint8(*safi))
	ctx := context.Background()
	s := server.NewBgpServer()
	go s.Serve()
	if err := s.StartBgp(ctx, &api.StartBgpRequest{Global: &api.Global{
		Asn: uint32(*asn), RouterId: "192.0.2.200", ListenPort: -1,
	}}); err != nil {
		return err
	}
	defer s.Stop()
	if err := s.AddPeer(ctx, &api.AddPeerRequest{Peer: &api.Peer{
		Conf:      &api.PeerConf{NeighborAddress: "127.0.0.1", PeerAsn: uint32(*asn)},
		Transport: &api.Transport{RemotePort: uint32(*port)},
		Timers:    &api.Timers{Config: &api.TimersConfig{ConnectRetry: 1, IdleHoldTimeAfterReset: 1}},
		AfiSafis: []*api.AfiSafi{{Config: &api.AfiSafiConfig{
			Family: &api.Family{Afi: api.Family_Afi(*afi), Safi: api.Family_Safi(*safi)}, Enabled: true,
		}}},
	}}); err != nil {
		return err
	}

	output := json.NewEncoder(os.Stdout)
	if err := output.Encode("ready"); err != nil {
		return err
	}
	input := bufio.NewScanner(os.Stdin)
	for input.Scan() {
		var reply any
		switch input.Text() {
		case "state":
			err := s.ListPeer(ctx, &api.ListPeerRequest{}, func(peer *api.Peer) {
				reply = peer.GetState().GetSessionState().String()
			})
			if err != nil {
				return err
			}
		case "routes":
			routes, err := readRoutes(s, family)
			if err != nil {
				return err
			}
			reply = routes
		default:
			return fmt.Errorf("unknown request %q", input.Text())
		}
		if err := output.Encode(reply); err != nil {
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
