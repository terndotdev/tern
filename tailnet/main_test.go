package main

import (
	"bytes"
	"encoding/json"
	"errors"
	"os"
	"strings"
	"testing"
)

const secretText = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f"

func TestTheTargetIsOnThisComputer(t *testing.T) {
	for target, fine := range map[string]bool{
		"127.0.0.1:3781": true, "[::1]:3781": true,
		"": false, "127.0.0.1": false, "127.0.0.1:0": false, "localhost:3781": false,
		"0.0.0.0:3781": false, "192.0.2.1:3781": false, "[::]:3781": false,
	} {
		if _, err := parse([]string{"-dir", "node", "-target", target}); (err == nil) != fine {
			t.Errorf("%q: %v", target, err)
		}
	}
	if _, err := parse([]string{"-target", "127.0.0.1:3781"}); err == nil {
		t.Error("it starts without a folder, and would use one of Tailscale's choice")
	}
}

func TestOnlyATestOnThisComputerReplacesTailscalesServersOrCertificate(t *testing.T) {
	for _, test := range []struct {
		control, certificate string
		fine                 bool
	}{
		{"http://127.0.0.1:5000", "", true},
		{"http://127.0.0.1:5000", "certificate", true},
		{"http://[::1]:5000", "certificate", true},
		{"", "certificate", false},
		{"https://192.0.2.1", "certificate", false},
		{"https://control.example", "", false},
		{"http://localhost:5000", "", false},
		{"127.0.0.1:5000", "", false},
	} {
		args := []string{"-dir", "node", "-target", "127.0.0.1:3781"}
		if test.control != "" {
			args = append(args, "-test-control", test.control)
		}
		if test.certificate != "" {
			args = append(args, "-test-certificate", test.certificate)
		}
		if _, err := parse(args); (err == nil) != test.fine {
			t.Errorf("%q with %q: %v", test.control, test.certificate, err)
		}
	}
}

// Someone who uses Tailscale for other things may have a key or a control server in their
// variables. Taken from there, tern would join a tailnet they never chose for it.
func TestTheUsersVariablesForTailscaleAreDropped(t *testing.T) {
	before := os.Environ()
	t.Cleanup(func() {
		os.Clearenv()
		for _, variable := range before {
			if name, value, ok := strings.Cut(variable, "="); ok && name != "" {
				os.Setenv(name, value)
			}
		}
	})
	dropped := []string{"TS_AUTHKEY", "TS_AUTH_KEY", "TS_CONTROL_URL", "TS_CLIENT_SECRET", "TSNET_FORCE_LOGIN", "TERN_TOKEN", "ts_id_token"}
	for _, name := range dropped {
		t.Setenv(name, "1")
	}
	t.Setenv("HTTPS_PROXY", "http://127.0.0.1:8080")
	if err := prepareEnvironment(false); err != nil {
		t.Fatal(err)
	}
	for _, name := range dropped {
		if value, set := os.LookupEnv(name); set {
			t.Errorf("%s is still %q", name, value)
		}
	}
	if os.Getenv("HTTPS_PROXY") == "" {
		t.Error("the proxy is gone, and some networks have no other way out")
	}
	for _, variable := range os.Environ() {
		name, _, _ := strings.Cut(variable, "=")
		if !kept[strings.ToUpper(name)] && !strings.HasPrefix(name, "TS_NETSTACK_KEEPALIVE_") {
			t.Errorf("%s was passed on", name)
		}
	}
}

func TestTheFirstLineHasTheSecretAndNoErrorRepeatsIt(t *testing.T) {
	if secret, err := readSecret([]byte(`{"secret":"` + secretText + `"}`)); err != nil || secret[31] != 0x1f {
		t.Errorf("%v, %v", secret, err)
	}
	for _, line := range []string{"", "{}", secretText, `{"secret":"` + secretText + `00"}`, `{"secret":"` + secretText[2:] + `"}`} {
		_, err := readSecret([]byte(line))
		if err == nil {
			t.Errorf("%q was taken", line)
		} else if strings.Contains(err.Error(), secretText[2:]) {
			t.Errorf("the error repeats the secret: %v", err)
		}
	}
}

func TestACommandIsReadOrRefusedAsAWhole(t *testing.T) {
	for line, want := range map[string]bool{`{"funnel":true}`: true, `{"funnel":false}`: false} {
		if on, err := readCommand([]byte(line)); err != nil || on != want {
			t.Errorf("%s: %v, %v", line, on, err)
		}
	}
	// Anything doubtful must not open a public address, nor close one.
	for _, line := range []string{"", "funnel on", "{}", `{"funnel":null}`, `{"funnel":"true"}`, `{"funnel":1}`} {
		if on, err := readCommand([]byte(line)); err == nil || on {
			t.Errorf("%q was taken as %v", line, on)
		}
	}
}

func TestAnErrorHoldsNoPageToSignIn(t *testing.T) {
	var out bytes.Buffer
	(&events{to: &out}).error("tailscale", errors.New("sign in at https://login.example/a/0123abc first"))
	var said event
	if err := json.Unmarshal(out.Bytes(), &said); err != nil {
		t.Fatal(err)
	}
	if said.Error != "sign in at <link> first" || said.Code != "tailscale" || said.URL != "" {
		t.Errorf("%+v", said)
	}
}

// The reader of the input sets this. If it had to wait, it would not see that tern-server is gone,
// and the helper would stay behind.
func TestAskingForFunnelWaitsForNobodyAndTheLastWordCounts(t *testing.T) {
	w := newWanted()
	for range 100 {
		w.set(true)
		w.set(false)
	}
	<-w.changed
	if w.on.Load() {
		t.Error("it opens though the last word was to close")
	}
	select {
	case <-w.changed:
		t.Error("what was asked for before is done as well")
	default:
	}
}
