// Command tern-tailnet joins the user's tailnet as a device of its own, ends TLS and copies each
// visitor's bytes to tern-server's remote listener. It is a process apart from tern-server, so that
// a crash here ends no agent. What the two say to each other is in docs/remote-access.md ("What the
// helper and the server say"). It knows nothing of pairing or sessions: who may do what is
// tern-server's to decide.
package main

import (
	"bufio"
	"errors"
	"io"
	"log"
	"os"
	"runtime/debug"
	"sync/atomic"
	"time"

	"github.com/terndotdev/tern/tailnet/internal/quiet"
)

// memoryLimit has Go collect garbage more often once what it manages comes near it, which is a part
// of what the process takes. Go goes over it rather than stop. With it two phones that copy as fast
// as they can stay well under the helper's 100 MB, which 80 MB here nearly reached. It is a first
// value, from runs of seconds: docs/remote-access.md ("What to measure").
const memoryLimit = 40 << 20

// closing is how long a tailnet that does not answer may keep the process once tern-server is gone.
const closing = 3 * time.Second

func main() {
	// Tailscale's code logs through here as well, and its lines may hold the page to sign in.
	log.SetOutput(io.Discard)
	debug.SetMemoryLimit(memoryLimit)
	out := &events{to: os.Stdout}

	with, err := parse(os.Args[1:])
	if err != nil {
		out.fail("start", err)
	}
	if err := prepareEnvironment(with.control != ""); err != nil {
		out.fail("start", err)
	}
	quiet.RefusePorts()

	in := bufio.NewScanner(os.Stdin)
	if !in.Scan() {
		if in.Err() == nil {
			return // tern-server was gone before it said anything.
		}
		out.fail("start", errors.New("the first line could not be read"))
	}
	secret, err := readSecret(in.Bytes())
	if err != nil {
		out.fail("start", err)
	}

	h := newHelper(with, secret, out)
	go func() {
		// This never waits for the tailnet. Otherwise a command that does would hide that
		// tern-server is gone, and this process would stay behind.
		for in.Scan() {
			if on, err := readCommand(in.Bytes()); err != nil {
				out.error("command", err)
			} else {
				h.funnelWanted.set(on)
			}
		}
		if err := in.Err(); err != nil {
			out.error("command", err) // Such as a line without an end. Nothing after it can be read.
		}
		out.ending.Store(true)
		time.AfterFunc(closing, func() { os.Exit(0) })
		h.close()
		os.Exit(0)
	}()
	if err := h.run(); err != nil {
		out.fail("start", err)
	}
}

// wanted is the last thing tern-server asked for. Setting it waits for nobody, and what was asked
// for before and not done yet is forgotten.
type wanted struct {
	on      atomic.Bool
	changed chan struct{}
}

func newWanted() *wanted { return &wanted{changed: make(chan struct{}, 1)} }

func (w *wanted) set(on bool) {
	w.on.Store(on)
	select {
	case w.changed <- struct{}{}:
	default: // A change nobody looked at yet: whoever does finds this one.
	}
}
