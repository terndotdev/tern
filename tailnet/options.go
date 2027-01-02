package main

import (
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"net/netip"
	"net/url"
	"os"
	"strings"

	"tailscale.com/envknob"

	"github.com/terndotdev/tern/tailnet/internal/wire"
)

// options are the arguments of a start.
type options struct {
	// dir keeps the node and its key. Whoever makes it makes it private.
	dir string
	// target is tern-server's remote listener.
	target netip.AddrPort
	// control and certificate are for tests alone: a control server on this computer, and a
	// folder with cert.pem and key.pem in place of a certificate from Let's Encrypt.
	control, certificate string
}

func parse(args []string) (options, error) {
	var with options
	flags := flag.NewFlagSet("tern-tailnet", flag.ContinueOnError)
	flags.SetOutput(io.Discard)
	flags.StringVar(&with.dir, "dir", "", "")
	target := flags.String("target", "", "")
	flags.StringVar(&with.control, "test-control", "", "")
	flags.StringVar(&with.certificate, "test-certificate", "", "")
	if err := flags.Parse(args); err != nil {
		return with, err
	}
	if flags.NArg() > 0 {
		return with, errors.New("there is an argument without a name")
	}
	if with.dir == "" {
		return with, errors.New("-dir has to name the folder that keeps the node")
	}
	var err error
	// Anywhere else the visitors' bytes and the secret would cross a network in the clear.
	if with.target, err = netip.ParseAddrPort(*target); err != nil || !with.target.Addr().IsLoopback() || with.target.Port() == 0 {
		return with, errors.New("-target has to be an address and port of this computer, such as 127.0.0.1:3781")
	}
	// A test's certificate never reaches a real tailnet, and no argument sends the helper to
	// somebody else's control server.
	if with.control == "" && with.certificate != "" {
		return with, errors.New("-test-certificate needs -test-control")
	}
	if with.control != "" {
		address, err := url.Parse(with.control)
		if err != nil {
			return with, errors.New("-test-control is no address")
		}
		if host, err := netip.ParseAddr(address.Hostname()); err != nil || !host.IsLoopback() {
			return with, errors.New("-test-control has to be on this computer")
		}
	}
	return with, nil
}

// kept are the variables the helper needs of the ones it was started with: what Windows needs to
// run a program, folders, and how to get out to the internet. Tailscale would take a key to sign in
// with, a control server and much more from others, and a tailnet's owner can have a device show its
// variables to the others.
var kept = map[string]bool{
	"SYSTEMROOT": true, "SYSTEMDRIVE": true, "PATH": true,
	"TEMP": true, "TMP": true, "TMPDIR": true, "HOME": true, "USERPROFILE": true,
	"HTTP_PROXY": true, "HTTPS_PROXY": true, "ALL_PROXY": true, "NO_PROXY": true,
	"SSL_CERT_FILE": true, "SSL_CERT_DIR": true,
}

// prepareEnvironment drops all other variables and sets what Tailscale has no other setting for.
func prepareEnvironment(test bool) error {
	for _, variable := range os.Environ() {
		// Windows has names such as "=C:".
		end := strings.Index(variable[1:], "=") + 1
		name := variable[:end]
		// Windows finds TS_AUTHKEY under ts_authkey as well.
		upper := strings.ToUpper(name)
		if end == 0 || kept[upper] {
			continue
		}
		if strings.HasPrefix(upper, "TS_") {
			// Tailscale has read some of them already. This takes them back, and leaves an
			// empty one, which goes as well.
			envknob.Setenv(upper, "")
			if err := os.Unsetenv(upper); err != nil {
				return fmt.Errorf("the variable %s cannot be dropped", upper)
			}
		}
		if err := os.Unsetenv(name); err != nil {
			return fmt.Errorf("the variable %s cannot be dropped", name)
		}
	}
	// A phone that lost its network keeps its places until the connection is known to be dead.
	// Tailscale's own two hours would lock it out when it comes back a few times.
	envknob.Setenv("TS_NETSTACK_KEEPALIVE_IDLE", "30s")
	envknob.Setenv("TS_NETSTACK_KEEPALIVE_INTERVAL", "10s")
	if test {
		envknob.Setenv("TS_PANIC_IF_HIT_MAIN_CONTROL", "true")
	}
	return nil
}

// readSecret reads the first line, {"secret":"<64 hex digits>"}. No error repeats any of it.
func readSecret(line []byte) (wire.Secret, error) {
	var first struct {
		Secret string `json:"secret"`
	}
	if json.Unmarshal(line, &first) != nil {
		return wire.Secret{}, errors.New("the first line has no secret")
	}
	return wire.ParseSecret(first.Secret)
}

// readCommand reads a later line, {"funnel":true} or {"funnel":false}.
func readCommand(line []byte) (funnel bool, err error) {
	var command struct {
		Funnel *bool `json:"funnel"`
	}
	if json.Unmarshal(line, &command) != nil || command.Funnel == nil {
		return false, errors.New("the command is not known")
	}
	return *command.Funnel, nil
}
