package main

import (
	"crypto/tls"
	"errors"
	"net"
	"sync"

	"tailscale.com/ipn"
	"tailscale.com/tsnet"
)

// funnel is the public address while it is open. Its zero value is closed.
type funnel struct {
	mu       sync.Mutex
	listener net.Listener
	// visitors are its connections. Closing the listener leaves them open.
	visitors map[*tls.Conn]struct{}
}

// openFunnel opens the public address, or says what is in the way. It opens for tern-server's
// command alone.
func (h *helper) openFunnel() {
	h.funnel.mu.Lock()
	open := h.funnel.listener != nil
	h.funnel.mu.Unlock()
	if !open {
		if !h.running.Load() {
			// Tailscale would wait here until the person signs in, however long that takes.
			h.out.error("funnel", errors.New("the computer is not connected to the tailnet"))
			return
		}
		listener, err := h.srv.ListenFunnel("tcp", port, tsnet.FunnelOnly(), tsnet.FunnelTLSConfig(h.tls))
		if err != nil {
			h.askToApprove("funnel", err)
			return
		}
		h.funnel.mu.Lock()
		h.funnel.listener, h.funnel.visitors = listener, map[*tls.Conn]struct{}{}
		h.funnel.mu.Unlock()
		if !h.funnelWanted.on.Load() {
			h.closeFunnel() // Told to meanwhile. Nobody was let in.
			return
		}
		go h.serveFunnel(listener)
	}
	on := true
	h.out.say(event{Event: "funnel", On: &on})
}

func (h *helper) serveFunnel(listener net.Listener) {
	for {
		accepted, err := listener.Accept()
		if err != nil {
			return // Closed.
		}
		secure, ok := accepted.(*tls.Conn)
		if !ok {
			accepted.Close()
			continue
		}
		// The relay says who the visitor is. Without that nobody can be told apart.
		visitor, ok := secure.NetConn().(*ipn.FunnelConn)
		if !ok || !h.funnel.enter(listener, secure) {
			accepted.Close()
			continue
		}
		go func() {
			defer h.funnel.leave(secure)
			h.carry(secure, visitor.Src, h.public)
		}()
	}
}

// enter keeps a visitor's connection, or refuses it when its listener was closed meanwhile.
func (f *funnel) enter(listener net.Listener, visitor *tls.Conn) bool {
	f.mu.Lock()
	defer f.mu.Unlock()
	if f.listener != listener {
		return false
	}
	f.visitors[visitor] = struct{}{}
	return true
}

func (f *funnel) leave(visitor *tls.Conn) {
	f.mu.Lock()
	defer f.mu.Unlock()
	delete(f.visitors, visitor)
}

// closeFunnel closes the public address and every connection that came through it.
func (h *helper) closeFunnel() {
	h.funnel.mu.Lock()
	listener, visitors := h.funnel.listener, h.funnel.visitors
	h.funnel.listener, h.funnel.visitors = nil, map[*tls.Conn]struct{}{}
	h.funnel.mu.Unlock()
	if listener != nil {
		for visitor := range visitors {
			// Not the TLS connection's own Close, whose goodbye waits for a visitor that
			// does not read.
			visitor.NetConn().Close()
		}
		if err := listener.Close(); err != nil {
			// Nobody is served any more, but Tailscale may go on announcing the address.
			h.out.fail("funnel", err)
		}
	}
	off := false
	h.out.say(event{Event: "funnel", On: &off})
}
