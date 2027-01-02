// Package wire writes what the helper puts in front of each connection to tern-server: a PROXY
// protocol v2 header that says who visits, with a secret that says the helper wrote it, since any
// program on the computer can connect to loopback.
//
// https://www.haproxy.org/download/3.0/doc/proxy-protocol.txt, section 2.2
package wire

import (
	"encoding/binary"
	"encoding/hex"
	"fmt"
	"net/netip"
)

// SecretSize is how many bytes the secret of a start has.
const SecretSize = 32

const (
	signature = "\r\n\r\n\x00\r\nQUIT\n"
	// proxied is version 2 with the command PROXY: the connection is a visitor's.
	proxied = 0x21
	tcp4    = 0x11
	tcp6    = 0x21
	// secretType is the first of the types the protocol leaves to applications.
	secretType = 0xE0
)

// Secret is what the helper and the server share from one start to the next.
type Secret [SecretSize]byte

// ParseSecret reads a secret in hex. Its error never holds any of the text.
func ParseSecret(text string) (Secret, error) {
	var secret Secret
	raw, err := hex.DecodeString(text)
	if err != nil || len(raw) != SecretSize {
		return secret, fmt.Errorf("the secret has to be %d bytes in hex", SecretSize)
	}
	copy(secret[:], raw)
	return secret, nil
}

// Header says that visitor opened this connection to target. Both addresses take IPv6's form when
// either needs it, as a header has one family for both.
func Header(visitor, target netip.AddrPort, secret Secret) []byte {
	from, to := visitor.Addr().Unmap().WithZone(""), target.Addr().Unmap().WithZone("")
	family := byte(tcp4)
	if from.Is6() || to.Is6() {
		family = tcp6
		from, to = netip.AddrFrom16(from.As16()), netip.AddrFrom16(to.As16())
	}
	rest := append(from.AsSlice(), to.AsSlice()...)
	rest = binary.BigEndian.AppendUint16(rest, visitor.Port())
	rest = binary.BigEndian.AppendUint16(rest, target.Port())
	rest = append(rest, secretType)
	rest = binary.BigEndian.AppendUint16(rest, SecretSize)
	rest = append(rest, secret[:]...)

	header := append([]byte(signature), proxied, family)
	header = binary.BigEndian.AppendUint16(header, uint16(len(rest)))
	return append(header, rest...)
}
