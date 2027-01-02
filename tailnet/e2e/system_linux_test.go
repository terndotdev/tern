package e2e

import (
	"encoding/hex"
	"fmt"
	"net/netip"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
)

// socketsOf reads /proc, since a container has no tool for it.
func socketsOf(pid int) (sockets, error) {
	handles, err := os.ReadDir(fmt.Sprintf("/proc/%d/fd", pid))
	if err != nil {
		return sockets{}, err
	}
	own := map[string]bool{}
	for _, handle := range handles {
		link, err := os.Readlink(filepath.Join("/proc", strconv.Itoa(pid), "fd", handle.Name()))
		if inode, ok := strings.CutPrefix(link, "socket:["); err == nil && ok {
			own[strings.TrimSuffix(inode, "]")] = true
		}
	}
	var found sockets
	for _, kind := range []string{"tcp", "tcp6", "udp", "udp6"} {
		table, err := os.ReadFile(fmt.Sprintf("/proc/%d/net/%s", pid, kind))
		if os.IsNotExist(err) {
			continue // The computer has no IPv6.
		}
		if err != nil {
			return sockets{}, err
		}
		for line := range strings.Lines(string(table)) {
			// "0: 0100007F:0050 00000000:0000 0A ..." with the inode tenth.
			f := strings.Fields(line)
			if len(f) < 10 || !own[f[9]] {
				continue
			}
			local, err := address(f[1])
			if err != nil {
				return sockets{}, err
			}
			remote, err := address(f[2])
			if err != nil {
				return sockets{}, err
			}
			switch {
			case remote.Port() != 0:
				found.remote = append(found.remote, remote.String())
			case strings.HasPrefix(kind, "udp"):
				found.addUDP(local.String())
			default:
				found.listening = append(found.listening, "tcp "+local.String())
			}
		}
	}
	return found, nil
}

// address reads "0100007F:0050". Each four bytes of an address are in the computer's own order.
func address(text string) (netip.AddrPort, error) {
	host, port, _ := strings.Cut(text, ":")
	bytes, err := hex.DecodeString(host)
	if err != nil {
		return netip.AddrPort{}, err
	}
	for part := range slices.Chunk(bytes, 4) {
		slices.Reverse(part)
	}
	ip, ok := netip.AddrFromSlice(bytes)
	number, err := strconv.ParseUint(port, 16, 16)
	if !ok || err != nil {
		return netip.AddrPort{}, fmt.Errorf("%q is no address", text)
	}
	return netip.AddrPortFrom(ip.Unmap(), uint16(number)), nil
}

// memoryOf is what a process has for itself alone, in bytes.
func memoryOf(pid int) (uint64, error) {
	text, err := os.ReadFile(fmt.Sprintf("/proc/%d/smaps_rollup", pid))
	if err != nil {
		return 0, err
	}
	var all uint64
	for line := range strings.Lines(string(text)) {
		if f := strings.Fields(line); len(f) > 1 && (f[0] == "Private_Clean:" || f[0] == "Private_Dirty:") {
			size, err := strconv.ParseUint(f[1], 10, 64)
			if err != nil {
				return 0, err
			}
			all += size << 10
		}
	}
	return all, nil
}
