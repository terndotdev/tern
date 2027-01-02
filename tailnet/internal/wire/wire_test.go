package wire

import (
	"encoding/hex"
	"encoding/json"
	"net/netip"
	"os"
	"strings"
	"testing"
)

// The examples are what both sides keep to: tern-server's tests can read the same file.
func TestAHeaderIsAsTheServerExpectsIt(t *testing.T) {
	text, err := os.ReadFile("../../testdata/proxy-headers.json")
	if err != nil {
		t.Fatal(err)
	}
	var examples []struct{ Visitor, Target, Secret, Header string }
	if err := json.Unmarshal(text, &examples); err != nil || len(examples) == 0 {
		t.Fatalf("%d examples, %v", len(examples), err)
	}
	for _, example := range examples {
		secret, err := ParseSecret(example.Secret)
		if err != nil {
			t.Fatal(err)
		}
		visitor, target := netip.MustParseAddrPort(example.Visitor), netip.MustParseAddrPort(example.Target)
		if got := hex.EncodeToString(Header(visitor, target, secret)); got != example.Header {
			t.Errorf("%s to %s:\n got %s\nwant %s", visitor, target, got, example.Header)
		}
	}
}

// A visitor over IPv4 may come as ::ffff:203.0.113.7, and the server's limits have to see one visitor.
func TestAnIPv4AddressInIPv6FormIsWrittenAsIPv4(t *testing.T) {
	target := netip.MustParseAddrPort("127.0.0.1:3781")
	mapped := Header(netip.MustParseAddrPort("[::ffff:203.0.113.7]:50000"), target, Secret{})
	plain := Header(netip.MustParseAddrPort("203.0.113.7:50000"), target, Secret{})
	if string(mapped) != string(plain) {
		t.Errorf("%x is not %x", mapped, plain)
	}
}

func TestASecretThatCannotBeReadIsNotRepeated(t *testing.T) {
	for _, text := range []string{"", "0011", strings.Repeat("zz", SecretSize), strings.Repeat("00", SecretSize+1)} {
		_, err := ParseSecret(text)
		if err == nil {
			t.Errorf("%q was taken", text)
		} else if text != "" && strings.Contains(err.Error(), text) {
			t.Errorf("the error repeats it: %v", err)
		}
	}
}
