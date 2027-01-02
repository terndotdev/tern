package caps

import (
	"net/netip"
	"testing"
)

// take counts a connection, and says whether there was room.
func take(c *Caps, from string) bool {
	_, ok := c.Take(netip.MustParseAddr(from))
	return ok
}

func TestAVisitorWithAllItsConnectionsKeepsNobodyElseOut(t *testing.T) {
	c := New(2, 10)
	if !take(c, "203.0.113.7") || !take(c, "203.0.113.7") {
		t.Fatal("refused below the limit")
	}
	if take(c, "203.0.113.7") || take(c, "::ffff:203.0.113.7") {
		t.Error("a third connection was let in")
	}
	if !take(c, "203.0.113.8") {
		t.Error("another visitor was kept out")
	}
}

func TestAWholeIPv6NetworkIsOneVisitor(t *testing.T) {
	c := New(1, 10)
	if !take(c, "2001:db8:0:1::1") || take(c, "2001:db8:0:1:ffff::1") {
		t.Error("a visitor gets more places with another address of its network")
	}
	if !take(c, "2001:db8:0:2::1") {
		t.Error("another network was kept out")
	}
}

// Tailscale gives every device of every tailnet an address in fd7a:115c:a1e0::/48, mostly in the
// same /64. Counted by that, two phones of a family would take each other's places.
func TestEachDeviceOfATailnetIsAVisitorOfItsOwn(t *testing.T) {
	c := New(1, 10)
	for _, device := range []string{"fd7a:115c:a1e0::1", "fd7a:115c:a1e0::2", "100.64.0.1", "100.64.0.2"} {
		if !take(c, device) {
			t.Errorf("%s was kept out by another device", device)
		}
		if take(c, device) {
			t.Errorf("%s got a second place", device)
		}
	}
}

func TestAllVisitorsTogetherHaveALimit(t *testing.T) {
	c := New(2, 2)
	if !take(c, "203.0.113.1") || !take(c, "203.0.113.2") || take(c, "203.0.113.3") {
		t.Error("the limit for everyone does not hold")
	}
}

func TestAConnectionThatEndsGivesItsPlaceBackOnce(t *testing.T) {
	c := New(1, 2)
	done, _ := c.Take(netip.MustParseAddr("203.0.113.1"))
	take(c, "203.0.113.2")
	done()
	done()
	if !take(c, "203.0.113.1") {
		t.Error("the place was not given back")
	}
	if take(c, "203.0.113.3") {
		t.Error("one connection gave back two places")
	}
}
