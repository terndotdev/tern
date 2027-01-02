package e2e

import (
	"strconv"
	"strings"
)

func socketsOf(pid int) (sockets, error) {
	out, err := output("lsof", "-nP", "-i", "-a", "-p", strconv.Itoa(pid))
	if err != nil && len(out) == 0 {
		// lsof fails the same way for a process that has none and for one that is gone.
		_, err = output("ps", "-p", strconv.Itoa(pid))
		return sockets{}, err
	}
	var found sockets
	for line := range strings.Lines(out) {
		// "name 12 user 3u IPv4 0x1 0t0 TCP 127.0.0.1:80->127.0.0.1:81 (ESTABLISHED)"
		f := strings.Fields(line)
		if len(f) < 9 || f[1] != strconv.Itoa(pid) {
			continue
		}
		local, remote, connected := strings.Cut(f[8], "->")
		switch {
		case connected:
			found.remote = append(found.remote, remote)
		case f[7] == "UDP":
			found.addUDP(local)
		default:
			found.listening = append(found.listening, "tcp "+local)
		}
	}
	return found, nil
}

// memoryOf is what a process has in memory, in bytes, with what it shares: no less than its own.
func memoryOf(pid int) (uint64, error) {
	out, err := output("ps", "-o", "rss=", "-p", strconv.Itoa(pid))
	if err != nil {
		return 0, err
	}
	size, err := strconv.ParseUint(strings.TrimSpace(out), 10, 64)
	return size << 10, err
}
