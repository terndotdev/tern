package e2e

import (
	"bufio"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"
)

// asParent has this program start the helper as tern-server would, and then be killed.
const asParent = "as-parent"

// event is a line of the helper's. It has every field that docs/remote-access.md names.
type event struct {
	Event, URL, Feature, State, Name, Expiry, Code, Error string
	IPs                                                   []string
	HTTPS, On                                             *bool
}

// String is short, for what a failed test prints.
func (e event) String() string {
	text := e.Event
	for _, part := range []string{e.State, e.Feature, e.Code, e.Error, e.Expiry, e.URL} {
		if part != "" {
			text += " " + part
		}
	}
	if e.On != nil {
		text += fmt.Sprint(" ", *e.On)
	}
	return text
}

// place is where helpers of one test run, one after the other.
type place struct {
	w      *world
	s      *server
	folder string // the node
	home   string // what the helper's user has as a home
	// private is what must never be in a file: the pages it named, and the secret.
	private []string
}

func newPlace(t *testing.T, w *world) *place {
	t.Helper()
	dir := t.TempDir()
	p := &place{w: w, s: newServer(t), folder: filepath.Join(dir, "빈 칸", "node"), home: filepath.Join(dir, "home")}
	for _, folder := range []string{p.folder, p.home} {
		if err := makePrivate(folder); err != nil {
			t.Fatal(err)
		}
	}
	p.private = []string{p.s.secretText(), w.marker}
	return p
}

func (p *place) arguments() []string {
	return []string{"-dir", p.folder, "-target", p.s.at.String(), "-test-control", p.w.control.BaseURL(), "-test-certificate", p.w.dir}
}

// helper is a running one.
type helper struct {
	p     *place
	cmd   *exec.Cmd
	input io.WriteCloser
	gone  chan struct{}

	mu      sync.Mutex
	events  []event
	changed chan struct{}
	crash   strings.Builder // what Go writes when a program breaks
	sockets sockets
	looks   int
}

// command starts the helper the way tern-server has to: with the variables it needs and no more.
func command(home string, arguments ...string) *exec.Cmd {
	cmd := exec.Command(program, arguments...)
	cmd.Env = []string{"HOME=" + home, "USERPROFILE=" + home, "APPDATA=" + home, "LOCALAPPDATA=" + home}
	for _, name := range []string{"SystemRoot", "SystemDrive", "TEMP", "TMP", "TMPDIR", "PATH"} {
		if value := os.Getenv(name); value != "" {
			cmd.Env = append(cmd.Env, name+"="+value)
		}
	}
	hide(cmd)
	return cmd
}

func (p *place) start(t *testing.T) *helper {
	t.Helper()
	h := &helper{p: p, cmd: command(p.home, p.arguments()...), gone: make(chan struct{}), changed: make(chan struct{})}
	h.input = must[io.WriteCloser](t)(h.cmd.StdinPipe())
	out := must[io.ReadCloser](t)(h.cmd.StdoutPipe())
	h.cmd.Stderr = &h.crash
	if err := h.cmd.Start(); err != nil {
		t.Fatal(err)
	}
	h.send(`{"secret":"` + p.s.secretText() + `"}`)
	quiet, looked := make(chan struct{}), make(chan struct{})
	go h.look(quiet, looked)
	go func() {
		h.listen(out)
		close(quiet)
		<-looked // Before the process is waited for, so that its id is still its own.
		h.cmd.Wait()
		close(h.gone)
	}()
	// Whatever a test is about, this holds at its end.
	t.Cleanup(func() {
		h.cmd.Process.Kill()
		<-h.gone
		h.mustBeQuiet(t)
	})
	return h
}

func (h *helper) send(line string) { fmt.Fprintln(h.input, line) }

// listen keeps what the helper says until its output ends.
func (h *helper) listen(out io.Reader) {
	lines := bufio.NewScanner(out)
	for lines.Scan() {
		var e event
		if json.Unmarshal(lines.Bytes(), &e) != nil {
			e = event{Event: "no JSON", Error: lines.Text()}
		}
		h.mu.Lock()
		h.events = append(h.events, e)
		if e.URL != "" {
			h.p.private = append(h.p.private, e.URL[strings.LastIndex(e.URL, "/")+1:])
		}
		close(h.changed)
		h.changed = make(chan struct{})
		h.mu.Unlock()
	}
}

// look remembers what the helper ever had open, until quiet closes.
func (h *helper) look(quiet, done chan struct{}) {
	defer close(done)
	for {
		if now, err := socketsOf(h.cmd.Process.Pid); err == nil {
			h.mu.Lock()
			h.looks++
			h.sockets.add(now)
			h.mu.Unlock()
		}
		select {
		case <-quiet:
			return
		case <-time.After(200 * time.Millisecond):
		}
	}
}

// count is how many events there were, to wait for one after them.
func (h *helper) count() int {
	h.mu.Lock()
	defer h.mu.Unlock()
	return len(h.events)
}

// find waits for an event after the first `after` ones.
func (h *helper) find(t *testing.T, after int, what string, is func(event) bool) event {
	t.Helper()
	deadline := time.After(patience)
	for {
		h.mu.Lock()
		events, changed := h.events, h.changed
		h.mu.Unlock()
		if i := slices.IndexFunc(events[after:], is); i >= 0 {
			return events[after+i]
		}
		select {
		case <-changed:
		case <-h.gone:
			t.Fatalf("the helper ended before %s, after the first %d of: %v\n%s", what, after, events, h.crash.String())
		case <-deadline:
			t.Fatalf("no %s within %v after the first %d of: %v", what, patience, after, events)
		}
	}
}

func (h *helper) wait(t *testing.T, name string, after int) event {
	t.Helper()
	return h.find(t, after, name, func(e event) bool { return e.Event == name })
}

// saw says whether there was such an event so far.
func (h *helper) saw(name string) bool {
	h.mu.Lock()
	defer h.mu.Unlock()
	return slices.ContainsFunc(h.events, func(e event) bool { return e.Event == name })
}

// join signs the helper in and waits until it serves the tailnet.
func (h *helper) join(t *testing.T) event {
	t.Helper()
	page := h.wait(t, "sign_in", 0)
	if !h.p.w.control.CompleteAuth(page.URL) {
		t.Fatal("the control server does not know the page to sign in")
	}
	h.wait(t, "tailnet", 0)
	return h.wait(t, "address", 0)
}

// stop closes the input, as tern-server does.
func (h *helper) stop(t *testing.T) {
	t.Helper()
	h.input.Close()
	h.mustEnd(t)
	if code := h.cmd.ProcessState.ExitCode(); code != 0 {
		t.Errorf("it ended with %d\n%s", code, h.crash.String())
	}
}

func (h *helper) mustEnd(t *testing.T) {
	t.Helper()
	select {
	case <-h.gone:
	case <-time.After(patience):
		t.Fatal("it still runs")
	}
}

// mustBeQuiet checks what holds for every helper, whatever it was told to do: no port, no
// connection to anyone but the test's servers, and nothing private in a file.
func (h *helper) mustBeQuiet(t *testing.T) {
	t.Helper()
	h.mu.Lock()
	defer h.mu.Unlock()
	if h.looks == 0 {
		t.Error("nobody looked at its sockets")
	}
	if len(h.sockets.listening) > 0 {
		t.Errorf("it listened on %v", h.sockets.listening)
	}
	for _, far := range h.sockets.remote {
		if !onLoopback(far) {
			t.Errorf("it was connected to %s", far)
		}
	}
	if found := filesWith(t, h.p.folder, h.p.private); len(found) > 0 {
		t.Errorf("a page or the secret is in %v", found)
	}
	if found := filesWith(t, h.p.home, []string{""}); len(found) > 0 {
		t.Errorf("it left %v in the user's home", found)
	}
}

// filesWith names the files under folder that hold any of the texts.
func filesWith(t *testing.T, folder string, texts []string) (found []string) {
	t.Helper()
	err := filepath.WalkDir(folder, func(path string, entry os.DirEntry, err error) error {
		if err != nil || entry.IsDir() {
			return err
		}
		data, err := os.ReadFile(path)
		if os.IsNotExist(err) {
			return nil // Written under another name and moved since.
		}
		if err == nil && slices.ContainsFunc(texts, func(text string) bool { return strings.Contains(string(data), text) }) {
			found = append(found, entry.Name())
		}
		return err
	})
	if err != nil && !os.IsNotExist(err) {
		t.Errorf("not every file could be read: %v", err)
	}
	return found
}

// beParent runs the helper as tern-server would, says its process id and waits to be killed.
func beParent(arguments []string) {
	program = arguments[0]
	home, secret := arguments[1], arguments[2]
	cmd := command(home, arguments[3:]...)
	input, err := cmd.StdinPipe()
	if err != nil {
		panic(err)
	}
	out, err := cmd.StdoutPipe()
	if err != nil {
		panic(err)
	}
	if err := cmd.Start(); err != nil {
		panic(err)
	}
	fmt.Fprintf(input, "{\"secret\":%q}\n", secret)
	lines := bufio.NewScanner(out)
	for lines.Scan() {
		var e event
		if json.Unmarshal(lines.Bytes(), &e) == nil && e.Event == "tailnet" {
			fmt.Println(cmd.Process.Pid)
		}
	}
}
