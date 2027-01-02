// Package e2e runs the helper as it ships against the control server and relay of Tailscale's own
// tests. Everything is on this computer: no Tailscale account, and no connection to its network.
//
// It builds the helper, or takes the one TERN_TAILNET names, such as the one in a package.
package e2e

import (
	"context"
	"fmt"
	"io"
	"log"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"tailscale.com/envknob"

	"github.com/terndotdev/tern/tailnet/internal/quiet"
)

// program is the helper to try.
var program string

func TestMain(m *testing.M) {
	log.SetOutput(io.Discard)
	if len(os.Args) > 1 && os.Args[1] == asParent {
		beParent(os.Args[2:])
		return
	}
	// The tests' own devices keep as quiet as the helper, and never reach Tailscale's servers.
	quiet.RefusePorts()
	envknob.SetNoLogsNoSupport()
	envknob.Setenv("TS_PANIC_IF_HIT_MAIN_CONTROL", "true")
	code, err := run(m)
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		code = 1
	}
	os.Exit(code)
}

func run(m *testing.M) (int, error) {
	if program = os.Getenv("TERN_TAILNET"); program != "" {
		var err error
		if program, err = filepath.Abs(program); err != nil {
			return 1, err
		}
		if _, err = os.Stat(program); err != nil {
			return 1, err
		}
		return m.Run(), nil
	}
	dir, err := os.MkdirTemp("", "tern-tailnet-")
	if err != nil {
		return 1, err
	}
	defer os.RemoveAll(dir)
	program = filepath.Join(dir, "tern-tailnet")
	if runtime.GOOS == "windows" {
		program += ".exe"
	}
	tags, err := buildTags()
	if err != nil {
		return 1, err
	}
	// The time limit of `go test` starts with the tests, so this needs one of its own. A build from
	// nothing takes a few minutes.
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Minute)
	defer cancel()
	build := exec.CommandContext(ctx, "go", "build", "-trimpath", "-tags", tags, "-o", program, "github.com/terndotdev/tern/tailnet")
	build.WaitDelay = 10 * time.Second // For a compiler it started, which holds its output open.
	if said, err := build.CombinedOutput(); err != nil {
		return 1, fmt.Errorf("the helper does not build: %w\n%s", err, said)
	}
	return m.Run(), nil
}

// buildTags reads the list every build of the helper takes its tags from.
func buildTags() (string, error) {
	text, err := os.ReadFile("../tags.txt")
	if err != nil {
		return "", err
	}
	var tags []string
	for line := range strings.Lines(string(text)) {
		if line = strings.TrimSpace(line); line != "" && !strings.HasPrefix(line, "#") {
			tags = append(tags, line)
		}
	}
	return strings.Join(tags, ","), nil
}
