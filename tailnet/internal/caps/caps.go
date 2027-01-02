// Package caps limits how many connections one visitor, and all of them together, may have open.
// Without it a single visitor takes every place the server has and keeps everyone else out.
package caps

import (
	"net/netip"
	"sync"

	"tailscale.com/net/tsaddr"
)

// Caps counts open connections.
type Caps struct {
	each, all int

	mu    sync.Mutex
	open  map[netip.Addr]int
	total int
}

// New allows each visitor `each` connections, and all of them `all`.
func New(each, all int) *Caps {
	return &Caps{each: each, all: all, open: map[netip.Addr]int{}}
}

// Take counts a connection of the visitor at a, or reports that there is no room for it. The
// caller calls done when the connection ends. Calling it again changes nothing.
func (c *Caps) Take(a netip.Addr) (done func(), ok bool) {
	a = counted(a)
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.open[a] >= c.each || c.total >= c.all {
		return nil, false
	}
	c.open[a]++
	c.total++
	return sync.OnceFunc(func() {
		c.mu.Lock()
		defer c.mu.Unlock()
		c.total--
		if c.open[a]--; c.open[a] == 0 {
			delete(c.open, a)
		}
	}), true
}

// counted is the address a visitor is counted by. A person's IPv6 network is a /64, so one visitor
// has all of it. In a tailnet all devices share one, and each has an address of its own.
func counted(a netip.Addr) netip.Addr {
	a = a.Unmap().WithZone("")
	if a.Is4() || tsaddr.IsTailscaleIP(a) {
		return a
	}
	network, err := a.Prefix(64)
	if err != nil {
		return a
	}
	return network.Addr()
}
