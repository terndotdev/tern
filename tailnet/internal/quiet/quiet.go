// Package quiet keeps Tailscale's library from listening on the computer it runs on. A port that
// others can reach is a way in from the local network, and on Windows the firewall asks about it.
package quiet

import (
	"errors"
	"net"
	"net/netip"
	"syscall"
	_ "unsafe" // for go:linkname

	"tailscale.com/feature/buildfeatures"
	_ "tailscale.com/ipn/ipnlocal"
)

// A build without the tags that keep the helper's promises (tags.txt) does not compile: each line
// then has the key true twice. Build and test through scripts/bundle-tailnet.sh and
// scripts/check-tailnet.sh, which pass them.
var (
	_ = map[bool]string{true: "", buildfeatures.HasUDPTransport: "needs ts_omit_udptransport"}
	_ = map[bool]string{true: "", buildfeatures.HasDNS: "needs ts_omit_dns"}
	_ = map[bool]string{true: "", buildfeatures.HasPortMapper: "needs ts_omit_portmapper"}
	_ = map[bool]string{true: "", buildfeatures.HasLogTail: "needs ts_omit_logtail"}
)

// initListenConfig is a private variable of Tailscale's, called before it opens the port for calls
// between devices. There is no setting for that port. If a new version renames the variable, this
// one is merely unused and the port opens, without an error from any build. So
// TestTailscaleStillAsksBeforeItListens reads Tailscale's source, scripts/check-tailnet.sh looks
// at the code of each system's program, and the tests in e2e watch the sockets of a running one.
//
//go:linkname initListenConfig tailscale.com/ipn/ipnlocal.initListenConfig
var initListenConfig func(*net.ListenConfig, netip.Addr, int) error

var errNoPort = errors.New("tern listens on no port of this computer")

// RefusePorts has Tailscale take calls between devices, a Funnel visitor's among them, inside its
// own network stack, which it does where it cannot listen. Call it before a node starts.
func RefusePorts() {
	initListenConfig = func(config *net.ListenConfig, _ netip.Addr, _ int) error {
		// Refused here, before the socket is bound. An error from this function itself would
		// stop Tailscale from taking the calls at all.
		config.Control = func(string, string, syscall.RawConn) error { return errNoPort }
		return nil
	}
}
