package e2e

import (
	"fmt"
	"os"
	"os/exec"
	"strings"
	"syscall"
	"unsafe"

	"golang.org/x/sys/windows"
)

// hide keeps a console window off the screen.
func hide(cmd *exec.Cmd) {
	cmd.SysProcAttr = &syscall.SysProcAttr{CreationFlags: windows.CREATE_NO_WINDOW}
}

func socketsOf(pid int) (sockets, error) {
	out, err := output("netstat", "-ano")
	if err != nil {
		return sockets{}, err
	}
	var found sockets
	for line := range strings.Lines(out) {
		// "TCP 127.0.0.1:80 0.0.0.0:0 LISTENING 12" and "UDP [::]:80 *:* 12". The state is in the
		// user's language.
		f := strings.Fields(line)
		if len(f) < 4 || f[len(f)-1] != fmt.Sprint(pid) {
			continue
		}
		switch {
		case f[0] == "UDP":
			found.addUDP(f[1])
		case strings.HasSuffix(f[2], ":0"):
			found.listening = append(found.listening, "tcp "+f[1])
		default:
			found.remote = append(found.remote, f[2])
		}
	}
	return found, nil
}

var memoryInfo = windows.NewLazySystemDLL("kernel32.dll").NewProc("K32GetProcessMemoryInfo")

// memoryOf is what a process has for itself alone, in bytes.
func memoryOf(pid int) (uint64, error) {
	process, err := windows.OpenProcess(windows.PROCESS_QUERY_LIMITED_INFORMATION, false, uint32(pid))
	if err != nil {
		return 0, err
	}
	defer windows.CloseHandle(process)
	// PROCESS_MEMORY_COUNTERS_EX
	var info struct {
		size, faults uint32
		counters     [8]uintptr
		private      uintptr
	}
	info.size = uint32(unsafe.Sizeof(info))
	if ok, _, err := memoryInfo.Call(uintptr(process), uintptr(unsafe.Pointer(&info)), uintptr(info.size)); ok == 0 {
		return 0, err
	}
	return uint64(info.private), nil
}

// hasEnded returns a channel that closes when a process ends that is no child of this one.
func hasEnded(pid int) (<-chan struct{}, error) {
	process, err := windows.OpenProcess(windows.SYNCHRONIZE, false, uint32(pid))
	if err != nil {
		return nil, err
	}
	ended := make(chan struct{})
	go func() {
		windows.WaitForSingleObject(process, windows.INFINITE)
		windows.CloseHandle(process)
		close(ended)
	}()
	return ended, nil
}

func user() (string, error) {
	token, err := windows.GetCurrentProcessToken().GetTokenUser()
	if err != nil {
		return "", err
	}
	return token.User.Sid.String(), nil
}

// makePrivate makes a folder as PRIVATE_FOLDER in crates/server-paths/src/access/windows.rs does.
func makePrivate(folder string) error {
	if err := os.MkdirAll(folder, 0o700); err != nil {
		return err
	}
	me, err := user()
	if err != nil {
		return err
	}
	access, err := windows.SecurityDescriptorFromString("D:P(A;OICI;FA;;;" + me + ")(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)")
	if err != nil {
		return err
	}
	list, _, err := access.DACL()
	if err != nil {
		return err
	}
	return windows.SetNamedSecurityInfo(folder, windows.SE_FILE_OBJECT,
		windows.DACL_SECURITY_INFORMATION|windows.PROTECTED_DACL_SECURITY_INFORMATION, nil, nil, list, nil)
}

// mustBePrivate fails when anyone but the user, the system and administrators may reach a file.
func mustBePrivate(path string) error {
	access, err := windows.GetNamedSecurityInfo(path, windows.SE_FILE_OBJECT, windows.DACL_SECURITY_INFORMATION)
	if err != nil {
		return err
	}
	me, err := user()
	if err != nil {
		return err
	}
	// Windows writes some accounts as two letters, such as LA for the built-in administrator.
	mine, err := windows.SecurityDescriptorFromString("D:(A;;FA;;;" + me + ")")
	if err != nil {
		return err
	}
	short := strings.TrimSuffix(strings.TrimPrefix(mine.String(), "D:(A;;FA;;;"), ")")
	entries := strings.Split(access.String(), "(")[1:]
	for _, entry := range entries {
		who := strings.TrimSuffix(entry[strings.LastIndex(entry, ";")+1:], ")")
		if who != short && who != "SY" && who != "BA" {
			return fmt.Errorf("%s may reach it", who)
		}
	}
	if len(entries) == 0 {
		return fmt.Errorf("it has no access list")
	}
	return nil
}
