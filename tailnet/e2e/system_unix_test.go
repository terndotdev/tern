//go:build unix

package e2e

import (
	"fmt"
	"os"
	"os/exec"
	"syscall"
	"time"
)

func hide(*exec.Cmd) {}

// hasEnded returns a channel that closes when a process ends that is no child of this one.
func hasEnded(pid int) (<-chan struct{}, error) {
	if err := syscall.Kill(pid, 0); err != nil {
		return nil, err
	}
	ended := make(chan struct{})
	go func() {
		for syscall.Kill(pid, 0) == nil {
			time.Sleep(5 * time.Millisecond)
		}
		close(ended)
	}()
	return ended, nil
}

func makePrivate(folder string) error { return os.MkdirAll(folder, 0o700) }

// mustBePrivate fails when anyone but the user may reach a file.
func mustBePrivate(path string) error {
	info, err := os.Stat(path)
	if err != nil {
		return err
	}
	if info.Mode().Perm()&0o077 != 0 {
		return fmt.Errorf("its mode is %04o", info.Mode().Perm())
	}
	return nil
}
