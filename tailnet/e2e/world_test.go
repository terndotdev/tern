package e2e

import (
	"bufio"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/hex"
	"encoding/json"
	"encoding/pem"
	"errors"
	"fmt"
	"math/big"
	"net"
	"net/http"
	"net/http/httptest"
	"net/netip"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"tailscale.com/client/local"
	"tailscale.com/derp/derpserver"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/tailcfg"
	"tailscale.com/tailcfg/nodecap"
	"tailscale.com/tsnet"
	"tailscale.com/tstest/integration/testcontrol"
	"tailscale.com/types/key"
)

const (
	tailnet    = "test.ts.net"
	helperName = "tern." + tailnet
	// patience is how long something may take that has to come. It only ends a test that hangs.
	patience = time.Minute
)

// world is Tailscale's network for one test. All of it listens on 127.0.0.1 alone.
type world struct {
	dir     string
	control *testcontrol.Server
	phones  []*tsnet.Server // devices of the tailnet
	relay   *tsnet.Server   // stands in for the relay Funnel's visitors come through
	roots   *x509.CertPool
	// marker is in the page that approves a feature, to look for it on disk.
	marker string
}

func random(size int) []byte {
	bytes := make([]byte, size)
	rand.Read(bytes) // It never fails.
	return bytes
}

func must[T any](t *testing.T) func(T, error) T {
	return func(value T, err error) T {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
		return value
	}
}

// loopback serves h on 127.0.0.1, where httptest alone may take ::1.
func loopback(t *testing.T, h http.Handler) *httptest.Server {
	t.Helper()
	s := httptest.NewUnstartedServer(h)
	s.Listener.Close()
	s.Listener = must[net.Listener](t)(net.Listen("tcp4", "127.0.0.1:0"))
	return s
}

// newWorld makes a tailnet with two phones. With domain empty it has HTTPS off.
func newWorld(t *testing.T, domain string) *world {
	t.Helper()
	silent := func(string, ...any) {}
	w := &world{dir: t.TempDir(), marker: hex.EncodeToString(random(12))}

	derp := derpserver.New(key.NewNode(), silent)
	relay := loopback(t, derpserver.Handler(derp))
	relay.Config.TLSNextProto = map[string]func(*http.Server, *tls.Conn, http.Handler){}
	relay.StartTLS()
	t.Cleanup(func() {
		relay.CloseClientConnections()
		relay.Close()
		derp.Close()
	})

	w.control = &testcontrol.Server{
		Logf:           silent,
		DNSConfig:      &tailcfg.DNSConfig{Proxied: true},
		MagicDNSDomain: domain,
		// One person's devices, which may ask each other for more than a stranger's may.
		AllNodesSameUser: true,
		// A new device may have certificates, and no Funnel until someone approves it.
		DefaultNodeCapabilities: &tailcfg.NodeCapMap{nodecap.HTTPS: nil},
		DERPMap: &tailcfg.DERPMap{OmitDefaultRegions: true, Regions: map[tailcfg.DERPRegionID]*tailcfg.DERPRegion{1: {
			RegionID: 1, RegionCode: "test", Nodes: []*tailcfg.DERPNode{{
				Name: "t1", RegionID: 1, HostName: "127.0.0.1", IPv4: "127.0.0.1", IPv6: "none", STUNPort: -1,
				DERPPort: relay.Listener.Addr().(*net.TCPAddr).Port, InsecureForTests: true,
			}},
		}}},
		// The page that approves a feature, which Tailscale's test server does not know.
		MaybeRejectRequest: func(r *http.Request) (int, string, string) {
			if r.URL.Path != "/machine/feature/query" {
				return 0, "", ""
			}
			answer, _ := json.Marshal(tailcfg.QueryFeatureResponse{URL: "https://example.invalid/approve/" + w.marker, ShouldWait: true})
			return http.StatusOK, "", string(answer)
		},
	}
	w.control.HTTPTestServer = loopback(t, w.control)
	w.control.HTTPTestServer.Start()
	t.Cleanup(func() {
		w.control.HTTPTestServer.CloseClientConnections()
		w.control.HTTPTestServer.Close()
	})

	w.makeCertificate(t)
	nodes := make([]*tsnet.Server, 3)
	failed := make([]error, len(nodes))
	var all sync.WaitGroup
	for i, name := range []string{"phone-1", "phone-2", "relay"} {
		nodes[i] = &tsnet.Server{Dir: filepath.Join(w.dir, name), Hostname: name, ControlURL: w.control.BaseURL(), UserLogf: silent, Logf: silent}
		t.Cleanup(func() { nodes[i].Close() })
		all.Go(func() {
			ctx, cancel := context.WithTimeout(t.Context(), patience)
			defer cancel()
			_, failed[i] = nodes[i].Up(ctx)
		})
	}
	all.Wait()
	if err := errors.Join(failed...); err != nil {
		t.Fatal(err)
	}
	w.phones, w.relay = nodes[:2], nodes[2]
	relayClient := must[*local.Client](t)(w.relay.LocalClient())
	w.control.SetUnsignedPeerAPIOnly(must[*ipnstate.Status](t)(relayClient.StatusWithoutPeers(t.Context())).Self.PublicKey, true)
	// From here on a person has to sign a device in.
	w.control.RequireAuth = true
	return w
}

// makeCertificate stands in for Let's Encrypt.
func (w *world) makeCertificate(t *testing.T) {
	t.Helper()
	newKey := func() *ecdsa.PrivateKey {
		return must[*ecdsa.PrivateKey](t)(ecdsa.GenerateKey(elliptic.P256(), rand.Reader))
	}
	authorityKey, leafKey := newKey(), newKey()
	authority := &x509.Certificate{
		SerialNumber: big.NewInt(1), Subject: pkix.Name{CommonName: "tern's tests"},
		NotBefore: time.Now().Add(-time.Hour), NotAfter: time.Now().Add(24 * time.Hour),
		IsCA: true, BasicConstraintsValid: true, KeyUsage: x509.KeyUsageCertSign,
	}
	leaf := &x509.Certificate{
		SerialNumber: big.NewInt(2), DNSNames: []string{helperName},
		NotBefore: authority.NotBefore, NotAfter: authority.NotAfter,
		KeyUsage: x509.KeyUsageDigitalSignature, ExtKeyUsage: []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
	}
	create := must[[]byte](t)
	root := create(x509.CreateCertificate(rand.Reader, authority, authority, &authorityKey.PublicKey, authorityKey))
	certificate := create(x509.CreateCertificate(rand.Reader, leaf, authority, &leafKey.PublicKey, authorityKey))
	private := create(x509.MarshalPKCS8PrivateKey(leafKey))
	for name, block := range map[string]*pem.Block{
		"cert.pem": {Type: "CERTIFICATE", Bytes: certificate}, "key.pem": {Type: "PRIVATE KEY", Bytes: private},
	} {
		if err := os.WriteFile(filepath.Join(w.dir, name), pem.EncodeToMemory(block), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	w.roots = x509.NewCertPool()
	w.roots.AddCert(must[*x509.Certificate](t)(x509.ParseCertificate(root)))
}

// nodes are the helper's device as the control server has it, once for each key. There is none
// before it joined.
func (w *world) nodes() (found []*tailcfg.Node) {
	for _, node := range w.control.AllNodes() {
		if node.Hostinfo.Valid() && node.Hostinfo.Hostname() == "tern" {
			found = append(found, node)
		}
	}
	return found
}

// node is the helper's device while it has one key.
func (w *world) node() *tailcfg.Node { return w.nodes()[0] }

func (w *world) approveFunnel() {
	w.control.SetNodeCapMap(w.node().Key, tailcfg.NodeCapMap{
		nodecap.HTTPS: nil, nodecap.Funnel: nil, nodecap.FunnelPorts + "?ports=443,8443,10000": nil,
	})
}

// A dialer opens a connection to the helper as one visitor, before TLS.
type dialer func(ctx context.Context) (net.Conn, error)

func (w *world) fromPhone(i int) dialer {
	return func(ctx context.Context) (net.Conn, error) {
		return w.phones[i].Dial(ctx, "tcp", netip.AddrPortFrom(w.node().Addresses[0].Addr(), 443).String())
	}
}

// fromInternet does what Tailscale's relay does for a visitor at source.
func (w *world) fromInternet(source string) dialer {
	return func(ctx context.Context) (net.Conn, error) {
		lc, err := w.relay.LocalClient()
		if err != nil {
			return nil, err
		}
		status, err := lc.Status(ctx)
		if err != nil {
			return nil, err
		}
		var at string
		for _, peer := range status.Peer {
			if peer.PublicKey == w.node().Key && len(peer.PeerAPIURL) > 0 {
				at = strings.TrimPrefix(peer.PeerAPIURL[0], "http://")
			}
		}
		if at == "" {
			return nil, errors.New("the relay does not know the helper yet")
		}
		c, err := w.relay.Dial(ctx, "tcp", at)
		if err != nil {
			return nil, err
		}
		if err := enter(ctx, c, at, source); err != nil {
			c.Close()
			return nil, err
		}
		return c, nil
	}
}

// enter asks the helper over c to take a visitor through Funnel.
func enter(ctx context.Context, c net.Conn, at, source string) error {
	if deadline, ok := ctx.Deadline(); ok {
		c.SetDeadline(deadline)
		defer c.SetDeadline(time.Time{})
	}
	request, err := http.NewRequest("POST", "/v0/ingress", nil)
	if err != nil {
		return err
	}
	request.Host = at
	request.Header.Set("Tailscale-Ingress-Src", source)
	request.Header.Set("Tailscale-Ingress-Target", helperName+":443")
	if err := request.Write(c); err != nil {
		return err
	}
	// The visitor speaks first in TLS, so nothing but the answer can be in the buffer.
	answer, err := http.ReadResponse(bufio.NewReader(c), request)
	if err != nil {
		return err
	}
	if answer.StatusCode != http.StatusSwitchingProtocols {
		return fmt.Errorf("the helper answered the relay with %d", answer.StatusCode)
	}
	return nil
}

// secure is a visitor's connection with TLS, which the helper ends.
func (w *world) secure(ctx context.Context, dial dialer) (*tls.Conn, error) {
	raw, err := dial(ctx)
	if err != nil {
		return nil, err
	}
	c := tls.Client(raw, &tls.Config{RootCAs: w.roots, ServerName: helperName})
	if err := c.HandshakeContext(ctx); err != nil {
		raw.Close()
		return nil, err
	}
	return c, nil
}

func (w *world) browser(dial dialer) *http.Client {
	return &http.Client{Timeout: patience, Transport: &http.Transport{
		DisableKeepAlives: true,
		DialTLSContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
			ctx, cancel := context.WithTimeout(ctx, 10*time.Second)
			defer cancel()
			return w.secure(ctx, dial)
		},
	}}
}
