package e2e

import (
	"bufio"
	"bytes"
	"context"
	"crypto/tls"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
	"sync"
	"testing"
	"time"

	"tailscale.com/client/local"
	"tailscale.com/ipn/ipnstate"
)

// eventually repeats what the tailnet has to hear of first.
func eventually[T any](t *testing.T, what string, try func() (T, error)) T {
	t.Helper()
	deadline := time.Now().Add(patience)
	for {
		value, err := try()
		if err == nil {
			return value
		}
		if time.Now().After(deadline) {
			t.Fatalf("%s: %v", what, err)
		}
		time.Sleep(100 * time.Millisecond)
	}
}

func (w *world) ask(t *testing.T, dial dialer, forwarded string) (seen, error) {
	t.Helper()
	request := must[*http.Request](t)(http.NewRequestWithContext(t.Context(), "GET", "https://"+helperName+"/who", nil))
	request.Header.Set("Origin", "https://"+helperName)
	request.Header.Set("X-Forwarded-For", forwarded)
	answer, err := w.browser(dial).Do(request)
	if err != nil {
		return seen{}, err
	}
	defer answer.Body.Close()
	var who seen
	return who, json.NewDecoder(answer.Body).Decode(&who)
}

// mustServe checks that a visitor is served, and that the server sees them and their request as sent.
func (w *world) mustServe(t *testing.T, dial dialer, visitor string) {
	t.Helper()
	const madeUp = "198.51.100.99"
	who := eventually(t, "the visitor is not served", func() (seen, error) { return w.ask(t, dial, madeUp) })
	if want := (seen{visitor, madeUp, helperName, "https://" + helperName}); who != want {
		t.Errorf("the server saw %+v, not %+v", who, want)
	}
}

func (w *world) addressOfPhone(t *testing.T, i int) string {
	t.Helper()
	ip4, _ := w.phones[i].TailscaleIPs()
	if !ip4.IsValid() {
		t.Fatal("the phone has no address")
	}
	return ip4.String()
}

// hold opens a connection the server keeps open.
func (w *world) hold(ctx context.Context, dial dialer) (*tls.Conn, error) {
	ctx, cancel := context.WithTimeout(ctx, 20*time.Second)
	defer cancel()
	c, err := w.secure(ctx, dial)
	if err != nil {
		return nil, err
	}
	if deadline, ok := ctx.Deadline(); ok {
		c.SetDeadline(deadline)
	}
	fmt.Fprintf(c, "GET /hold HTTP/1.1\r\nHost: %s\r\n\r\n", helperName)
	status, err := bufio.NewReader(c).ReadString('\n')
	if err != nil || status != "HTTP/1.1 200 OK\r\n" {
		c.NetConn().Close()
		return nil, errors.Join(err, errors.New("not served"))
	}
	c.SetDeadline(time.Time{})
	return c, nil
}

// isClosed waits for the other side to close c, for as long as limit.
func isClosed(c net.Conn, limit time.Duration) bool {
	c.SetReadDeadline(time.Now().Add(limit))
	_, err := io.Copy(io.Discard, c)
	var late net.Error
	return !(errors.As(err, &late) && late.Timeout())
}

// openFunnel asks until the approval reached the helper.
func (h *helper) openFunnel(t *testing.T) {
	t.Helper()
	h.p.w.approveFunnel()
	eventually(t, "Funnel does not open", func() (event, error) {
		after := h.count()
		h.send(`{"funnel":true}`)
		e := h.find(t, after, "answer to the command", func(e event) bool {
			return e.Event == "funnel" || e.Event == "approve" || e.Event == "error"
		})
		if e.Event != "funnel" || !*e.On {
			return e, fmt.Errorf("%+v", e)
		}
		return e, nil
	})
}

func (h *helper) closeFunnel(t *testing.T) {
	t.Helper()
	after := h.count()
	h.send(`{"funnel":false}`)
	if e := h.wait(t, "funnel", after); *e.On {
		t.Fatal("Funnel is still open")
	}
}

func TestAPersonSignsInAndTheServerLearnsWhoVisits(t *testing.T) {
	t.Parallel()
	w := newWorld(t, tailnet)
	p := newPlace(t, w)
	h := p.start(t)
	page := h.wait(t, "sign_in", 0)
	// Tailscale's log held the page while the sign-in waited, before it was left out of the build.
	if found := filesWith(t, p.folder, []string{filepath.Base(page.URL)}); len(found) > 0 {
		t.Errorf("the page to sign in is in %v while it waits", found)
	}
	address := h.join(t)
	if address.Name != helperName || len(address.IPs) != 2 || !*address.HTTPS {
		t.Errorf("its address is %+v", address)
	}
	for i := range w.phones {
		w.mustServe(t, w.fromPhone(i), w.addressOfPhone(t, i))
	}
	if err := mustBePrivate(filepath.Join(p.folder, "tailscaled.state")); err != nil {
		t.Errorf("the node's key: %v", err)
	}
	h.stop(t)
}

// Tailscale would look up names for the user's other devices, and open a UDP port for each. What
// this looks for is in mustBeQuiet, at its end.
func TestAnotherDeviceCannotMakeItOpenAPort(t *testing.T) {
	t.Parallel()
	w := newWorld(t, tailnet)
	h := newPlace(t, w).start(t)
	h.join(t)
	w.mustServe(t, w.fromPhone(0), w.addressOfPhone(t, 0))

	status := must[*ipnstate.Status](t)(must[*local.Client](t)(w.phones[0].LocalClient()).Status(t.Context()))
	peer := status.Peer[w.node().Key]
	if peer == nil || len(peer.PeerAPIURL) == 0 {
		t.Fatalf("the phone cannot ask the helper: %+v", peer)
	}
	browser := w.phones[0].HTTPClient()
	browser.Timeout = patience
	answer := must[*http.Response](t)(browser.Get(peer.PeerAPIURL[0] + "/dns-query?q=tern.invalid"))
	answer.Body.Close()
	if answer.StatusCode < 400 {
		t.Errorf("it answers DNS with %d", answer.StatusCode)
	}
	for _, port := range []string{"53", "443", "5353"} {
		c := must[net.Conn](t)(w.phones[0].Dial(t.Context(), "udp", net.JoinHostPort(peer.TailscaleIPs[0].String(), port)))
		c.Write([]byte("anyone?"))
		c.Close()
	}
	// Two looks at its sockets after that.
	h.mu.Lock()
	looks := h.looks
	h.mu.Unlock()
	eventually(t, "nobody looks at its sockets", func() (int, error) {
		h.mu.Lock()
		defer h.mu.Unlock()
		if h.looks < looks+2 {
			return 0, errors.New("not yet")
		}
		return h.looks, nil
	})
}

func TestFunnelOpensWhenToldAndClosesWithItsConnections(t *testing.T) {
	t.Parallel()
	w := newWorld(t, tailnet)
	h := newPlace(t, w).start(t)
	h.join(t)
	const visitor = "203.0.113.7"
	stranger := w.fromInternet(visitor + ":50000")

	h.send(`{"funnel":true}`)
	if e := h.wait(t, "approve", 0); e.Feature != "funnel" || filepath.Base(e.URL) != w.marker {
		t.Errorf("before the approval it says %+v", e)
	}
	h.openFunnel(t)
	w.mustServe(t, stranger, visitor)

	guest := eventually(t, "a stranger stays connected", func() (*tls.Conn, error) { return w.hold(t.Context(), stranger) })
	phone := eventually(t, "a phone stays connected", func() (*tls.Conn, error) { return w.hold(t.Context(), w.fromPhone(0)) })
	h.closeFunnel(t)
	if !isClosed(guest, patience) {
		t.Error("the stranger is still connected")
	}
	if isClosed(phone, time.Second) {
		t.Error("the phone was cut off as well")
	}
	if c, err := w.hold(t.Context(), stranger); err == nil {
		c.NetConn().Close()
		t.Error("a stranger still gets in")
	}
	h.openFunnel(t)
	w.mustServe(t, stranger, visitor)
}

func TestOneVisitorCannotTakeEveryPlace(t *testing.T) {
	t.Parallel()
	w := newWorld(t, tailnet)
	p := newPlace(t, w)
	h := p.start(t)
	h.join(t)
	h.openFunnel(t)
	const greedy, other = "203.0.113.50", "203.0.113.51"
	w.mustServe(t, w.fromInternet(other+":40000"), other)

	var mu sync.Mutex
	var held []*tls.Conn
	var all sync.WaitGroup
	for i := range 40 {
		all.Go(func() {
			if c, err := w.hold(t.Context(), w.fromInternet(greedy+":"+strconv.Itoa(50000+i))); err == nil {
				mu.Lock()
				held = append(held, c)
				mu.Unlock()
			}
		})
	}
	all.Wait()
	if len(held) != 16 || p.s.connectionsOf(greedy) != 16 {
		t.Fatalf("%d of 40 were served, and %d reached the server", len(held), p.s.connectionsOf(greedy))
	}
	w.mustServe(t, w.fromInternet(other+":40001"), other)
	held[0].NetConn().Close()
	eventually(t, "a connection that ended makes no room", func() (*tls.Conn, error) {
		return w.hold(t.Context(), w.fromInternet(greedy+":60000"))
	})
	h.closeFunnel(t)
	eventually(t, "the server keeps connections", func() (int64, error) {
		if left := p.s.open.Load(); left != 0 {
			return left, fmt.Errorf("%d are open", left)
		}
		return 0, nil
	})
}

func TestStartedAgainItIsTheSameDevice(t *testing.T) {
	t.Parallel()
	w := newWorld(t, tailnet)
	p := newPlace(t, w)
	first := p.start(t)
	before := first.join(t)
	node := w.node()
	first.stop(t)

	second := p.start(t)
	after := second.wait(t, "address", 0)
	if second.saw("sign_in") || !slices.Equal(after.IPs, before.IPs) || after.Name != before.Name || w.node().Key != node.Key {
		t.Errorf("it was %+v and is %+v", before, after)
	}
	w.mustServe(t, w.fromPhone(0), w.addressOfPhone(t, 0))
}

// A killed helper leaves in its folder that Funnel is open. Without anyone asking for it, the next
// one must not let strangers in.
func TestAfterACrashItServesAgainWithFunnelClosed(t *testing.T) {
	t.Parallel()
	w := newWorld(t, tailnet)
	p := newPlace(t, w)
	first := p.start(t)
	first.join(t)
	first.openFunnel(t)
	const visitor = "203.0.113.7"
	stranger := w.fromInternet(visitor + ":50000")
	w.mustServe(t, stranger, visitor)
	first.cmd.Process.Kill()
	first.mustEnd(t)

	second := p.start(t)
	second.wait(t, "tailnet", 0)
	w.mustServe(t, w.fromPhone(0), w.addressOfPhone(t, 0))
	if second.saw("sign_in") {
		t.Error("the person has to sign in again")
	}
	if c, err := w.hold(t.Context(), stranger); err == nil {
		c.NetConn().Close()
		t.Error("a stranger gets in")
	}
	second.openFunnel(t)
	w.mustServe(t, stranger, visitor)
	second.closeFunnel(t)
	if c, err := w.hold(t.Context(), stranger); err == nil {
		c.NetConn().Close()
		t.Error("a stranger gets in after Funnel closed")
	}
}

func TestItEndsWhenItsParentIsKilled(t *testing.T) {
	t.Parallel()
	w := newWorld(t, tailnet)
	p := newPlace(t, w)
	first := p.start(t)
	first.join(t)
	first.stop(t)

	self := must[string](t)(os.Executable())
	// Without the limit, one that says nothing would outlive the test, and keep its helper.
	ctx, cancel := context.WithTimeout(t.Context(), patience)
	defer cancel()
	parent := exec.CommandContext(ctx, self, append([]string{asParent, program, p.home, p.s.secretText()}, p.arguments()...)...)
	hide(parent)
	out := must[io.ReadCloser](t)(parent.StdoutPipe())
	if err := parent.Start(); err != nil {
		t.Fatal(err)
	}
	var pid int
	_, err := fmt.Fscan(out, &pid)
	if err != nil {
		parent.Process.Kill()
		parent.Wait()
		t.Fatalf("the parent has no helper: %v", err)
	}
	ended := must[<-chan struct{}](t)(hasEnded(pid))
	parent.Process.Kill()
	parent.Wait()
	select {
	case <-ended:
	case <-time.After(patience):
		t.Error("the helper still runs")
		if left, err := os.FindProcess(pid); err == nil {
			left.Kill()
		}
	}
}

// Commands that came before the sign-in once filled the helper's reader, which then never saw that
// tern-server was gone. The helper stayed behind for good.
func TestItEndsWhileItWaitsForASignInWithCommandsUndone(t *testing.T) {
	t.Parallel()
	w := newWorld(t, tailnet)
	h := newPlace(t, w).start(t)
	h.wait(t, "sign_in", 0)
	for range 50 {
		h.send(`{"funnel":true}`)
	}
	h.stop(t)
}

func TestAnExpiredKeyAsksForANewSignInAndKeepsTheAddress(t *testing.T) {
	t.Parallel()
	w := newWorld(t, tailnet)
	h := newPlace(t, w).start(t)
	before := h.join(t)
	// While it signs in again the server has the device twice, under its old key and its new one.
	expires := func(in time.Duration) {
		for _, node := range w.nodes() {
			node.KeyExpiry = time.Now().Add(in)
			w.control.UpdateNode(node)
		}
	}
	expires(time.Hour)
	h.find(t, 0, "address with an end of its key", func(e event) bool { return e.Event == "address" && e.Expiry != "" })

	after := h.count()
	expires(-time.Minute)
	page := h.wait(t, "sign_in", after)
	h.send(`{"funnel":true}`)
	if e := h.find(t, after, "answer to the command", func(e event) bool { return e.Event == "error" || e.Event == "funnel" }); e.Code != "funnel" {
		t.Errorf("asked for Funnel meanwhile it says %+v", e)
	}
	// The test server gives the new key the end of the old one, where Tailscale gives a new one.
	expires(180 * 24 * time.Hour)
	after = h.count()
	if !w.control.CompleteAuth(page.URL) {
		t.Fatal("the control server does not know the page to sign in")
	}
	if now := h.wait(t, "address", after); !slices.Equal(now.IPs, before.IPs) || now.Name != before.Name {
		t.Errorf("it was %+v and is %+v", before, now)
	}
	h.stop(t)
}

// Without HTTPS a browser cannot connect at all, and nothing else would say why.
func TestATailnetWithoutHTTPSNamesThePageThatTurnsItOn(t *testing.T) {
	t.Parallel()
	w := newWorld(t, "")
	h := newPlace(t, w).start(t)
	if address := h.join(t); *address.HTTPS {
		t.Errorf("its address is %+v", address)
	}
	if e := h.wait(t, "approve", 0); e.Feature != "https" || filepath.Base(e.URL) != w.marker {
		t.Errorf("it says %+v", e)
	}
}

// Not beside the others, so that the numbers mean something. An hour and a day are measured by
// hand (docs/remote-access.md, "What to measure").
func TestItsMemoryStaysUnderItsLimitWhileTwoPhonesCopy(t *testing.T) {
	const limit, size, rounds = 100 << 20, 10 << 20, 5
	w := newWorld(t, tailnet)
	h := newPlace(t, w).start(t)
	h.join(t)
	for i := range w.phones {
		w.mustServe(t, w.fromPhone(i), w.addressOfPhone(t, i))
	}
	now := func() uint64 { return must[uint64](t)(memoryOf(h.cmd.Process.Pid)) }
	start := now()
	copied := make(chan error, len(w.phones))
	for i := range w.phones {
		go func() {
			for range rounds {
				if err := echo(w.browser(w.fromPhone(i)), size); err != nil {
					copied <- err
					return
				}
			}
			copied <- nil
		}()
	}
	// The most it takes is while bytes are on their way, not after.
	most, looks := start, 0
	tick := time.NewTicker(50 * time.Millisecond)
	defer tick.Stop()
	for busy := len(w.phones); busy > 0; {
		select {
		case err := <-copied:
			if err != nil {
				t.Fatal(err)
			}
			busy--
		case <-tick.C:
			most, looks = max(most, now()), looks+1
		}
	}
	mb := func(bytes uint64) float64 { return float64(bytes) / (1 << 20) }
	t.Logf("%.1f MB before, %.1f MB at most in %d looks, %.1f MB after %d MB each way", mb(start), mb(most), looks, mb(now()), len(w.phones)*rounds*size>>20)
	if most > limit {
		t.Errorf("it took %.1f MB", mb(most))
	}
}

// echo sends bytes and checks that the same come back.
func echo(browser *http.Client, size int) error {
	sent := random(size)
	answer, err := browser.Post("https://"+helperName+"/echo", "application/octet-stream", bytes.NewReader(sent))
	if err != nil {
		return err
	}
	defer answer.Body.Close()
	got, err := io.ReadAll(answer.Body)
	if err == nil && !bytes.Equal(got, sent) {
		err = fmt.Errorf("%d bytes came back, or others than were sent", len(got))
	}
	return err
}
