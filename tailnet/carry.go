package main

import (
	"context"
	"crypto/tls"
	"io"
	"net"
	"net/netip"
	"sync"
	"time"

	"github.com/terndotdev/tern/tailnet/internal/caps"
	"github.com/terndotdev/tern/tailnet/internal/wire"
)

// carry ends one visitor's TLS and copies the bytes to tern-server and back, untouched, after a
// header that says who they are. tern-server compares `Origin` with `Host`, so changing either here
// would lock the web client out.
func (h *helper) carry(visitor *tls.Conn, from netip.AddrPort, room *caps.Caps) {
	defer visitor.NetConn().Close()
	done, ok := room.Take(from.Addr())
	if !ok {
		return
	}
	defer done()
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	err := visitor.HandshakeContext(ctx)
	cancel()
	if err != nil {
		return
	}
	connected, err := net.DialTimeout("tcp", h.with.target.String(), 5*time.Second)
	if err != nil {
		return // tern-server closed its remote listener. The visitor tries again.
	}
	defer connected.Close()
	server, ok := connected.(*net.TCPConn)
	if !ok {
		return
	}
	if _, err := server.Write(wire.Header(from, h.with.target, h.secret)); err != nil {
		return
	}
	// Each way ends by itself: a visitor may be done asking while the answer still comes.
	pass := func(to, from halfCloser) {
		if _, err := io.Copy(to, from); err != nil {
			// One side is gone, so the other has nobody to talk to.
			server.Close()
			visitor.NetConn().Close()
			return
		}
		_ = to.CloseWrite() // It fails when that side is gone, and then the other way ends as well.
	}
	var both sync.WaitGroup
	both.Go(func() { pass(server, visitor) })
	both.Go(func() { pass(visitor, server) })
	both.Wait()
}

type halfCloser interface {
	io.ReadWriter
	CloseWrite() error
}
