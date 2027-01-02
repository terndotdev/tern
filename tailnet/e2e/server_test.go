package e2e

import (
	"bufio"
	"crypto/subtle"
	"encoding/binary"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io"
	"net"
	"net/http"
	"net/netip"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

// server stands in for tern-server's remote listener: it serves a connection only after a header
// with this start's secret, and takes the visitor to be who that header names.
type server struct {
	at     netip.AddrPort
	secret []byte
	open   atomic.Int64 // connections that showed the header and did not end
	mu     sync.Mutex
	ever   map[netip.Addr]int // how many connections each visitor ever had
}

// seen is what a request looked like to the server.
type seen struct{ Visitor, Forwarded, Host, Origin string }

func newServer(t *testing.T) *server {
	t.Helper()
	l := must[net.Listener](t)(net.Listen("tcp4", "127.0.0.1:0"))
	s := &server{at: l.Addr().(*net.TCPAddr).AddrPort(), secret: random(32), ever: map[netip.Addr]int{}}
	mux := http.NewServeMux()
	mux.HandleFunc("/who", func(w http.ResponseWriter, r *http.Request) {
		from := netip.MustParseAddrPort(r.RemoteAddr)
		json.NewEncoder(w).Encode(seen{from.Addr().String(), r.Header.Get("X-Forwarded-For"), r.Host, r.Header.Get("Origin")})
	})
	mux.HandleFunc("/echo", func(w http.ResponseWriter, r *http.Request) {
		http.NewResponseController(w).EnableFullDuplex()
		io.Copy(w, r.Body)
	})
	mux.HandleFunc("/hold", func(w http.ResponseWriter, r *http.Request) {
		http.NewResponseController(w).Flush()
		<-r.Context().Done()
	})
	serving := &http.Server{Handler: mux}
	checked := &checkedListener{Listener: l, s: s, ready: make(chan net.Conn), closed: make(chan struct{})}
	go checked.check()
	go serving.Serve(checked)
	t.Cleanup(func() { serving.Close() })
	return s
}

func (s *server) secretText() string { return hex.EncodeToString(s.secret) }

func (s *server) connectionsOf(visitor string) int {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.ever[netip.MustParseAddr(visitor)]
}

// checkedListener hands out the connections whose header is right. A silent one holds up no other.
type checkedListener struct {
	net.Listener
	s      *server
	ready  chan net.Conn
	closed chan struct{}
	once   sync.Once
}

func (l *checkedListener) check() {
	for {
		c, err := l.Listener.Accept()
		if err != nil {
			l.once.Do(func() { close(l.closed) })
			return
		}
		go func() {
			c.SetReadDeadline(time.Now().Add(10 * time.Second))
			in := bufio.NewReader(c)
			from, err := readHeader(in, l.s.secret)
			if err != nil {
				c.Close()
				return
			}
			c.SetReadDeadline(time.Time{})
			l.s.mu.Lock()
			l.s.ever[from.Addr()]++
			l.s.mu.Unlock()
			l.s.open.Add(1)
			visit := &visit{Conn: c, in: in, from: net.TCPAddrFromAddrPort(from), ended: sync.OnceFunc(func() { l.s.open.Add(-1) })}
			select {
			case l.ready <- visit:
			case <-l.closed:
				visit.Close()
			}
		}()
	}
}

func (l *checkedListener) Accept() (net.Conn, error) {
	select {
	case c := <-l.ready:
		return c, nil
	case <-l.closed:
		return nil, net.ErrClosed
	}
}

type visit struct {
	net.Conn
	in    *bufio.Reader
	from  net.Addr
	ended func()
}

func (v *visit) Read(p []byte) (int, error) { return v.in.Read(p) }
func (v *visit) RemoteAddr() net.Addr       { return v.from }
func (v *visit) Close() error               { v.ended(); return v.Conn.Close() }

var errHeader = errors.New("no header of the helper")

// readHeader takes the PROXY v2 header off in and returns who visits.
func readHeader(in io.Reader, secret []byte) (netip.AddrPort, error) {
	head := make([]byte, 16)
	if _, err := io.ReadFull(in, head); err != nil || string(head[:13]) != "\r\n\r\n\x00\r\nQUIT\n\x21" {
		return netip.AddrPort{}, errHeader
	}
	size := map[byte]int{0x11: 4, 0x21: 16}[head[13]]
	rest := make([]byte, binary.BigEndian.Uint16(head[14:]))
	// Two addresses, two ports, and the secret after its type and length.
	if size == 0 || len(rest) != 2*size+4+3+len(secret) {
		return netip.AddrPort{}, errHeader
	}
	if _, err := io.ReadFull(in, rest); err != nil {
		return netip.AddrPort{}, errHeader
	}
	field := rest[2*size+4:]
	if field[0] != 0xE0 || int(binary.BigEndian.Uint16(field[1:])) != len(secret) || subtle.ConstantTimeCompare(field[3:], secret) != 1 {
		return netip.AddrPort{}, errHeader
	}
	from, _ := netip.AddrFromSlice(rest[:size])
	return netip.AddrPortFrom(from.Unmap(), binary.BigEndian.Uint16(rest[2*size:])), nil
}
