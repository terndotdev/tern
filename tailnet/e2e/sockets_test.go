package e2e

import (
	"context"
	"net"
	"net/netip"
	"os"
	"os/exec"
	"slices"
	"strings"
	"testing"
	"time"
)

// sockets is what a process has open: what it listens on, and who it is connected to.
type sockets struct{ listening, remote []string }

func (s *sockets) add(more sockets) {
	for _, pair := range []struct {
		to   *[]string
		from []string
	}{{&s.listening, more.listening}, {&s.remote, more.remote}} {
		*pair.to = append(*pair.to, pair.from...)
		slices.Sort(*pair.to)
		*pair.to = slices.Compact(*pair.to)
	}
}

// addUDP counts a UDP socket without a peer as one that listens, unless it is on loopback: there
// Tailscale opens one for a moment, to see whether the computer has IPv6, which nobody else can
// reach and no firewall asks about.
func (s *sockets) addUDP(local string) {
	if !onLoopback(local) {
		s.listening = append(s.listening, "udp "+local)
	}
}

// onLoopback says whether an address with a port is this computer's own.
func onLoopback(address string) bool {
	host, _, err := net.SplitHostPort(address)
	if err != nil {
		return false
	}
	ip, err := netip.ParseAddr(host)
	return err == nil && ip.Unmap().IsLoopback()
}

// What the other tests conclude from seeing no port rests on this: a port that is there is seen.
func TestAPortThatIsOpenIsSeen(t *testing.T) {
	l := must[net.Listener](t)(net.Listen("tcp4", "127.0.0.1:0"))
	defer l.Close()
	c := must[net.Conn](t)(net.Dial("tcp4", l.Addr().String()))
	defer c.Close()
	now := must[sockets](t)(socketsOf(os.Getpid()))
	if !slices.ContainsFunc(now.listening, func(at string) bool { return strings.HasSuffix(at, l.Addr().String()) }) {
		t.Errorf("%s is not in %v", l.Addr(), now.listening)
	}
	if !slices.Contains(now.remote, l.Addr().String()) {
		t.Errorf("the connection to %s is not in %v", l.Addr(), now.remote)
	}
	var all sockets
	all.addUDP("0.0.0.0:5000")
	all.addUDP("[::]:5000")
	all.addUDP("[::1]:5000")
	if len(all.listening) != 2 {
		t.Errorf("of the UDP ports, %v count", all.listening)
	}
}

// output runs one of the system's tools. One that hangs would keep a test from ever ending.
func output(name string, arguments ...string) (string, error) {
	ctx, cancel := context.WithTimeout(context.Background(), patience)
	defer cancel()
	cmd := exec.CommandContext(ctx, name, arguments...)
	cmd.WaitDelay = time.Second
	hide(cmd)
	out, err := cmd.Output()
	return string(out), err
}
