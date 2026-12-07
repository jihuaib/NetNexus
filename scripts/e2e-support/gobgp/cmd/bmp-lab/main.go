// Two GoBGP speakers exchange routes on IPv4 and IPv6 loopback sessions.
// Only the receiving router connects to the BMP collector.
package main

import (
	"bufio"
	"context"
	"encoding/json"
	"fmt"
	"net"
	"net/netip"
	"os"

	"github.com/osrg/gobgp/v4/api"
	"github.com/osrg/gobgp/v4/pkg/apiutil"
	"github.com/osrg/gobgp/v4/pkg/packet/bgp"
	"github.com/osrg/gobgp/v4/pkg/server"
)

type family struct {
	Key       string
	AFI       uint16
	SAFI      uint8
	Transport string
	RD        string
	RT        string
}

type config struct {
	CollectorAddress string
	CollectorPort    uint32
	RouterID, PeerID string
	RouterAS, PeerAS uint32
	Families         []family
}

type route struct {
	Index  uint32
	Prefix netip.Prefix
	Label  uint32
}

type request struct {
	Action string
	Family string
	Routes []route
}

type lab struct {
	router, peer *server.BgpServer
	conf         config
}

var transports = []struct{ network, address string }{
	{"ipv4", "127.0.0.1"},
	{"ipv6", "::1"},
}

func (l *lab) start(ctx context.Context) error {
	tcp, err := net.Listen("tcp4", "127.0.0.1:0")
	if err != nil {
		return err
	}
	port := tcp.Addr().(*net.TCPAddr).Port
	if err := tcp.Close(); err != nil {
		return err
	}

	go l.router.Serve()
	go l.peer.Serve()
	if err := l.router.StartBgp(ctx, &api.StartBgpRequest{Global: &api.Global{
		Asn: l.conf.RouterAS, RouterId: l.conf.RouterID, ListenPort: int32(port),
		ListenAddresses: []string{transports[0].address, transports[1].address},
	}}); err != nil {
		return err
	}
	if err := l.peer.StartBgp(ctx, &api.StartBgpRequest{Global: &api.Global{
		Asn: l.conf.PeerAS, RouterId: l.conf.PeerID, ListenPort: -1,
	}}); err != nil {
		return err
	}
	for _, t := range transports {
		var afs []*api.AfiSafi
		for _, f := range l.conf.Families {
			if f.Transport == t.network {
				afs = append(afs, &api.AfiSafi{Config: &api.AfiSafiConfig{
					Family:  &api.Family{Afi: api.Family_Afi(f.AFI), Safi: api.Family_Safi(f.SAFI)},
					Enabled: true,
				}})
			}
		}
		neighbor := func(asn uint32, passive bool) *api.AddPeerRequest {
			return &api.AddPeerRequest{Peer: &api.Peer{
				Conf:      &api.PeerConf{NeighborAddress: t.address, PeerAsn: asn},
				Transport: &api.Transport{LocalAddress: t.address, RemotePort: uint32(port), PassiveMode: passive},
				Timers:    &api.Timers{Config: &api.TimersConfig{ConnectRetry: 2, IdleHoldTimeAfterReset: 1}},
				AfiSafis:  afs,
			}}
		}
		if err := l.router.AddPeer(ctx, neighbor(l.conf.PeerAS, true)); err != nil {
			return err
		}
		if err := l.peer.AddPeer(ctx, neighbor(l.conf.RouterAS, false)); err != nil {
			return err
		}
	}
	return l.router.AddBmp(ctx, &api.AddBmpRequest{
		Address: l.conf.CollectorAddress, Port: l.conf.CollectorPort,
		Policy: api.AddBmpRequest_MONITORING_POLICY_ALL, StatisticsTimeout: 2,
		SysName: "netnexus-gobgp-router", SysDescr: "GoBGP BMP interoperability lab",
	})
}

func (f family) path(r route) (*apiutil.Path, error) {
	rf := bgp.NewFamily(f.AFI, f.SAFI)
	nh := netip.MustParseAddr("127.0.0.1")
	if f.Transport == "ipv6" {
		nh = netip.IPv6Loopback()
	}
	attrs := []bgp.PathAttributeInterface{bgp.NewPathAttributeOrigin(0)}
	var nlri bgp.NLRI
	var err error
	switch rf {
	case bgp.RF_FS_IPv4_UC, bgp.RF_FS_IPv6_UC:
		return flowSpecPath(rf, r.Prefix)
	case bgp.RF_SR_POLICY_IPv4, bgp.RF_SR_POLICY_IPv6:
		var policyAttrs []bgp.PathAttributeInterface
		nlri, policyAttrs, err = srPolicyNLRI(rf, r, f.RT)
		attrs = append(attrs, policyAttrs...)
	case bgp.RF_LS:
		var lsAttr bgp.PathAttributeInterface
		nlri, lsAttr, err = linkStateRoute(r)
		attrs = append(attrs, lsAttr)
	case bgp.RF_IPv4_UC, bgp.RF_IPv6_UC, bgp.RF_IPv4_MC, bgp.RF_IPv6_MC:
		nlri, err = bgp.NewIPAddrPrefix(r.Prefix)
	case bgp.RF_IPv4_VPN, bgp.RF_IPv6_VPN, bgp.RF_EVPN:
		rd, err := bgp.ParseRouteDistinguisher(f.RD)
		if err != nil {
			return nil, err
		}
		rt, err := bgp.ParseRouteTarget(f.RD)
		if err != nil {
			return nil, err
		}
		communities := []bgp.ExtendedCommunityInterface{rt}
		if rf == bgp.RF_EVPN {
			gateway := nh
			if r.Prefix.Addr().Is6() {
				gateway = netip.IPv6Loopback()
			}
			nlri, err = bgp.NewEVPNIPPrefixRoute(rd, bgp.EthernetSegmentIdentifier{}, 0,
				uint8(r.Prefix.Bits()), r.Prefix.Addr(), gateway, r.Label)
			communities = append(communities, bgp.NewRoutersMacExtended("02:00:00:00:01:05"))
		} else {
			nlri, err = bgp.NewLabeledVPNIPAddrPrefix(r.Prefix, *bgp.NewMPLSLabelStack(r.Label), rd)
		}
		if err != nil {
			return nil, err
		}
		attrs = append(attrs, bgp.NewPathAttributeExtendedCommunities(communities))
	default:
		return nil, fmt.Errorf("unsupported address family %v", rf)
	}
	if err != nil {
		return nil, err
	}
	reach, err := bgp.NewPathAttributeMpReachNLRI(rf, []bgp.PathNLRI{{NLRI: nlri}}, nh)
	if err != nil {
		return nil, err
	}
	return &apiutil.Path{Family: rf, Nlri: nlri, Attrs: append(attrs, reach)}, nil
}

func (l *lab) apply(req request) error {
	for _, f := range l.conf.Families {
		if f.Key != req.Family {
			continue
		}
		paths := make([]*apiutil.Path, 0, len(req.Routes))
		for _, r := range req.Routes {
			p, err := f.path(r)
			if err != nil {
				return fmt.Errorf("%s route index %d: %w", f.Key, r.Index, err)
			}
			paths = append(paths, p)
		}
		switch req.Action {
		case "add":
			_, err := l.peer.AddPath(apiutil.AddPathRequest{Paths: paths})
			return err
		case "add-local":
			_, err := l.router.AddPath(apiutil.AddPathRequest{Paths: paths})
			return err
		case "withdraw":
			return l.peer.DeletePath(apiutil.DeletePathRequest{Paths: paths})
		default:
			return fmt.Errorf("unknown action %q", req.Action)
		}
	}
	return fmt.Errorf("unknown address family %q", req.Family)
}

type status struct {
	IPv4Established bool              `json:"ipv4Established"`
	IPv6Established bool              `json:"ipv6Established"`
	BMPConnected    bool              `json:"bmpConnected"`
	Received        map[string]uint64 `json:"received"`
}

func (l *lab) status(ctx context.Context) (status, error) {
	s := status{Received: make(map[string]uint64)}
	err := l.router.ListPeer(ctx, &api.ListPeerRequest{}, func(p *api.Peer) {
		established := p.State.SessionState == api.PeerState_SESSION_STATE_ESTABLISHED
		if p.Conf.NeighborAddress == "::1" {
			s.IPv6Established = established
		} else {
			s.IPv4Established = established
		}
		for _, af := range p.AfiSafis {
			f := af.Config.Family
			key := bgp.NewFamily(uint16(f.Afi), uint8(f.Safi)).String()
			s.Received[key] = af.State.GetReceived()
		}
	})
	if err != nil {
		return s, err
	}
	err = l.router.ListBmp(ctx, &api.ListBmpRequest{}, func(b *api.ListBmpResponse_BmpStation) {
		s.BMPConnected = b.State.Uptime.GetSeconds() > b.State.Downtime.GetSeconds()
	})
	return s, err
}

func run() error {
	if len(os.Args) != 2 {
		return fmt.Errorf("expected a JSON lab configuration")
	}
	l := lab{router: server.NewBgpServer(), peer: server.NewBgpServer()}
	if err := json.Unmarshal([]byte(os.Args[1]), &l.conf); err != nil {
		return err
	}
	if _, err := netip.ParseAddr(l.conf.CollectorAddress); err != nil {
		return err
	}
	ctx := context.Background()
	if err := l.start(ctx); err != nil {
		return err
	}
	defer l.router.Stop()
	defer l.peer.Stop()
	output := json.NewEncoder(os.Stdout)
	if err := output.Encode("ready"); err != nil {
		return err
	}
	input := bufio.NewScanner(os.Stdin)
	input.Buffer(make([]byte, 4096), 1024*1024)
	for input.Scan() {
		var reply any = true
		switch input.Text() {
		case "status":
			s, err := l.status(ctx)
			if err != nil {
				return err
			}
			reply = s
		case "down":
			for _, t := range transports {
				if err := l.peer.DeletePeer(ctx, &api.DeletePeerRequest{Address: t.address}); err != nil {
					return err
				}
			}
		default:
			var req request
			if err := json.Unmarshal(input.Bytes(), &req); err != nil {
				return err
			}
			if err := l.apply(req); err != nil {
				return err
			}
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
