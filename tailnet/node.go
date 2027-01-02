package main

import (
	"context"
	"crypto/tls"
	"encoding/json"
	"errors"
	"net/netip"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"tailscale.com/client/local"
	"tailscale.com/ipn"
	"tailscale.com/ipn/ipnstate"
	"tailscale.com/tsnet"

	"github.com/terndotdev/tern/tailnet/internal/caps"
	"github.com/terndotdev/tern/tailnet/internal/wire"
)

// How many connections are open at once. tern-server serves 256 that have no open socket yet, so
// strangers, who come through Funnel, can never fill more than half.
const (
	eachVisitor   = 16
	allOfTailnet  = 128
	allFromFunnel = 128
)

// port is the one a browser asks for when an address has none. Funnel has it too.
const port = ":443"

// helper is the node and what runs on it.
type helper struct {
	out     *events
	with    options
	secret  wire.Secret
	srv     *tsnet.Server
	lc      *local.Client
	tls     *tls.Config
	tailnet *caps.Caps
	public  *caps.Caps
	// started says that there is a node to close, and running that it is signed in and connected.
	started, running atomic.Bool

	watching context.Context
	stop     context.CancelFunc

	funnelWanted *wanted
	funnel       funnel
}

func newHelper(with options, secret wire.Secret, out *events) *helper {
	silent := func(string, ...any) {}
	h := &helper{
		out:    out,
		with:   with,
		secret: secret,
		srv: &tsnet.Server{
			Dir: with.dir,
			// The name is public for good with the first certificate, so it is never the computer's.
			Hostname:   "tern",
			ControlURL: with.control,
			UserLogf:   silent,
			Logf:       silent,
		},
		tailnet:      caps.New(eachVisitor, allOfTailnet),
		public:       caps.New(eachVisitor, allFromFunnel),
		funnelWanted: newWanted(),
	}
	h.watching, h.stop = context.WithCancel(context.Background())
	return h
}

// run joins the tailnet and serves until something breaks that only a new start can mend.
func (h *helper) run() error {
	if err := h.srv.Start(); err != nil {
		return err
	}
	h.started.Store(true)
	var err error
	if h.lc, err = h.srv.LocalClient(); err != nil {
		return err
	}
	if h.tls, err = h.certificates(); err != nil {
		return err
	}
	joined := make(chan struct{})
	go h.watch(sync.OnceFunc(func() { close(joined) }))
	<-joined
	// A helper that was killed while Funnel was open left that in its folder. The first call of
	// this takes it back, before anyone is served.
	if _, err := h.srv.Up(h.watching); err != nil {
		return err
	}
	if err := h.serveTailnet(); err != nil {
		return err
	}
	for range h.funnelWanted.changed {
		if h.funnelWanted.on.Load() {
			h.openFunnel()
		} else {
			h.closeFunnel()
		}
	}
	return nil
}

// close leaves the tailnet, with Funnel closed first so that no folder says it is open.
func (h *helper) close() {
	if !h.started.Load() {
		return // Closing a node while it starts is not allowed, and nobody knows of this one yet.
	}
	h.closeFunnel()
	// Closing the node waits for whoever still watches it, which is this program.
	h.stop()
	_ = h.srv.Close() // The process ends next, whatever this says.
}

func (h *helper) certificates() (*tls.Config, error) {
	config := &tls.Config{NextProtos: []string{"http/1.1"}, MinVersion: tls.VersionTLS12}
	if h.with.certificate == "" {
		config.GetCertificate = h.lc.GetCertificate
		return config, nil
	}
	folder := h.with.certificate
	pair, err := tls.LoadX509KeyPair(filepath.Join(folder, "cert.pem"), filepath.Join(folder, "key.pem"))
	if err != nil {
		return nil, err
	}
	config.Certificates = []tls.Certificate{pair}
	return config, nil
}

// watch says what the node is doing for as long as the process runs, and calls joined whenever it
// has an address.
func (h *helper) watch(joined func()) {
	bus, err := h.lc.WatchIPNBus(h.watching, ipn.NotifyInitialState)
	if err != nil {
		h.out.fail("tailscale", err)
	}
	defer bus.Close()
	var state ipn.State
	var page, address string
	for {
		news, err := bus.Next()
		if err != nil {
			h.out.fail("tailscale", err)
		}
		if news.ErrMessage != nil {
			h.out.error("tailscale", errors.New(*news.ErrMessage))
		}
		if news.BrowseToURL != nil && *news.BrowseToURL != "" && *news.BrowseToURL != page {
			page = *news.BrowseToURL
			h.out.say(event{Event: "sign_in", URL: page})
		}
		if news.State != nil && *news.State != state {
			state = *news.State
			h.running.Store(state == ipn.Running)
			h.out.say(event{Event: "state", State: state.String()})
			if state == ipn.NeedsLogin && address != "" {
				// The key expired. tsnet asks for a page by itself only when it starts.
				if err := h.lc.StartLoginInteractive(h.watching); err != nil {
					h.out.error("sign_in", err)
				}
			}
		}
		if state != ipn.Running {
			continue
		}
		status, err := h.lc.StatusWithoutPeers(h.watching)
		if err != nil {
			h.out.error("tailscale", err)
			continue
		}
		if status.Self == nil || len(status.TailscaleIPs) == 0 {
			continue // It has no address yet, and there is more news when it does.
		}
		where := addressOf(status)
		line, err := json.Marshal(where)
		if err != nil || string(line) == address {
			continue
		}
		address = string(line)
		h.out.say(where)
		if !*where.HTTPS {
			go h.askToApprove("https", errors.New("the tailnet has HTTPS off"))
		}
		joined()
	}
}

func addressOf(status *ipnstate.Status) event {
	https := len(status.CertDomains) > 0
	where := event{Event: "address", Name: strings.TrimSuffix(status.Self.DNSName, "."), HTTPS: &https}
	for _, ip := range status.TailscaleIPs {
		where.IPs = append(where.IPs, ip.String())
	}
	if status.Self.KeyExpiry != nil {
		where.Expiry = status.Self.KeyExpiry.UTC().Format(time.RFC3339)
	}
	return where
}

// askToApprove says which page turns on what the tailnet lacks, and why it is needed.
func (h *helper) askToApprove(feature string, why error) {
	ctx, cancel := context.WithTimeout(h.watching, 10*time.Second)
	defer cancel()
	// Tailscale calls HTTPS by what its own command needs it for.
	asked := map[string]string{"https": "serve", "funnel": "funnel"}[feature]
	answer, err := h.lc.QueryFeature(ctx, asked)
	if err != nil || answer == nil || answer.URL == "" {
		h.out.error(feature, errors.Join(why, err))
		return
	}
	h.out.say(event{Event: "approve", Feature: feature, URL: answer.URL})
}

func (h *helper) serveTailnet() error {
	listener, err := h.srv.Listen("tcp", port)
	if err != nil {
		return err
	}
	on := true
	h.out.say(event{Event: "tailnet", On: &on})
	go func() {
		for {
			visitor, err := listener.Accept()
			if err != nil {
				h.out.fail("tailnet", err)
			}
			from, err := netip.ParseAddrPort(visitor.RemoteAddr().String())
			if err != nil {
				visitor.Close()
				continue
			}
			go h.carry(tls.Server(visitor, h.tls), from, h.tailnet)
		}
	}()
	return nil
}
