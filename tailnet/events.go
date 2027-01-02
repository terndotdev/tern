package main

import (
	"encoding/json"
	"io"
	"os"
	"regexp"
	"sync"
	"sync/atomic"
)

// event is a line on standard output.
type event struct {
	Event string `json:"event"`
	// URL is a page for the person to open. tern-server shows it and never logs it.
	URL string `json:"url,omitempty"`
	// Feature is what the page of `approve` turns on, "https" or "funnel".
	Feature string   `json:"feature,omitempty"`
	State   string   `json:"state,omitempty"`
	Name    string   `json:"name,omitempty"`
	IPs     []string `json:"ips,omitempty"`
	Expiry  string   `json:"expiry,omitempty"`
	HTTPS   *bool    `json:"https,omitempty"`
	On      *bool    `json:"on,omitempty"`
	// Code says which part failed, for tern-server to act on, and Error what happened, which
	// holds no page and may be logged.
	Code  string `json:"code,omitempty"`
	Error string `json:"error,omitempty"`
}

type events struct {
	mu sync.Mutex
	to io.Writer
	// ending is set once tern-server is gone. What fails after that fails because of it.
	ending atomic.Bool
}

func (e *events) say(what event) {
	if e.ending.Load() {
		return // On Unix, writing to a server that is gone would end the process half closed.
	}
	line, err := json.Marshal(what)
	if err != nil {
		return // Every field is text or a switch, which JSON always holds.
	}
	e.mu.Lock()
	defer e.mu.Unlock()
	// A server that does not read any more has closed the input as well, which ends the helper.
	_, _ = e.to.Write(append(line, '\n'))
}

// link is an address in a text, a page to sign in among them.
var link = regexp.MustCompile(`[A-Za-z][A-Za-z0-9+.-]*://\S+`)

func (e *events) error(code string, err error) {
	e.say(event{Event: "error", Code: code, Error: link.ReplaceAllString(err.Error(), "<link>")})
}

// fail ends the helper over err. tern-server starts it again.
func (e *events) fail(code string, err error) {
	if e.ending.Load() {
		select {} // The end is on its way, and is no failure.
	}
	e.error(code, err)
	os.Exit(1)
}
