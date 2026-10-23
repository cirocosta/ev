//go:build linux && amd64

package microvm

import (
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"os"
	"strconv"
	"strings"

	"golang.org/x/sys/unix"
)

// ObserveProcess reads one live process identity through a pidfd fence. It
// performs no signaling. Missing, inaccessible or exited processes are errors,
// never evidence that a machine's disks are safe to reuse.
func ObserveProcess(pid int) (ProcessIdentity, error) {
	fd, err := openProcess(pid)
	if err != nil {
		return ProcessIdentity{}, err
	}
	defer func() { _ = unix.Close(fd) }()
	identity, err := readProcessIdentity(pid)
	if err == nil {
		err = requireLive(fd)
	}
	if err != nil {
		return ProcessIdentity{}, fmt.Errorf("observe microVM process: %w", err)
	}
	return identity, nil
}

func openProcess(pid int) (int, error) {
	if pid <= 0 || pid > 1<<31-1 {
		return -1, errors.New("microVM process requires a positive Linux PID")
	}
	fd, err := unix.PidfdOpen(pid, 0)
	if err != nil {
		return -1, fmt.Errorf("pin microVM process identity: %w", err)
	}
	return fd, nil
}

func readProcessIdentity(pid int) (ProcessIdentity, error) {
	boot, err := readProc("/proc/sys/kernel/random/boot_id", 64)
	if err != nil {
		return ProcessIdentity{}, err
	}
	stat, err := readProc(procPath(pid, "stat"), 16<<10)
	if err != nil {
		return ProcessIdentity{}, err
	}
	ticks, err := processStartTicks(string(stat), pid)
	if err != nil {
		return ProcessIdentity{}, err
	}
	executable, err := inspectFile(procPath(pid, "exe"))
	if err != nil {
		return ProcessIdentity{}, err
	}
	identity := ProcessIdentity{pid, strings.TrimSpace(string(boot)), ticks, executable}
	if !identity.valid() {
		return ProcessIdentity{}, errors.New("invalid microVM process identity")
	}
	return identity, nil
}

func processStartTicks(stat string, pid int) (uint64, error) {
	// comm may contain spaces, closing parentheses and newlines. The last
	// closing parenthesis separates it from the fixed numeric fields.
	opening, closing := strings.IndexByte(stat, '('), strings.LastIndexByte(stat, ')')
	if opening < 1 || closing < opening || strings.TrimSpace(stat[:opening]) != strconv.Itoa(pid) {
		return 0, errors.New("invalid microVM process stat identity")
	}
	fields := strings.Fields(stat[closing+1:])
	if len(fields) < 20 || len(fields[0]) != 1 {
		return 0, errors.New("incomplete microVM process stat")
	}
	ticks, err := strconv.ParseUint(fields[19], 10, 64)
	if err != nil || ticks == 0 {
		return 0, errors.New("invalid microVM process start identity")
	}
	return ticks, nil
}

func inspectFile(path string) (FileIdentity, error) {
	var stat unix.Stat_t
	if err := unix.Stat(path, &stat); err != nil {
		return FileIdentity{}, err
	}
	identity := FileIdentity{stat.Dev, stat.Ino, stat.Size}
	if stat.Mode&unix.S_IFMT != unix.S_IFREG || !identity.valid() {
		return FileIdentity{}, errors.New("microVM process requires nonempty regular backing files")
	}
	return identity, nil
}

func readProc(path string, limit int64) ([]byte, error) {
	file, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer func() { _ = file.Close() }()
	data, err := io.ReadAll(io.LimitReader(file, limit+1))
	if err != nil {
		return nil, err
	}
	if int64(len(data)) > limit {
		return nil, errors.New("microVM process evidence exceeds its size bound")
	}
	return data, nil
}

func procPath(pid int, name string) string {
	return "/proc/" + strconv.Itoa(pid) + "/" + name
}

func (f FileIdentity) valid() bool { return f.Inode != 0 && f.Size > 0 }

func (p ProcessIdentity) valid() bool {
	return p.PID > 0 && p.PID <= 1<<31-1 && p.StartTicks != 0 && p.Executable.valid() &&
		len(p.BootID) == 36 && p.BootID[8] == '-' && p.BootID[13] == '-' &&
		p.BootID[18] == '-' && p.BootID[23] == '-' &&
		canonicalHex(strings.ReplaceAll(p.BootID, "-", ""), 16)
}

func canonicalHex(value string, size int) bool {
	data, err := hex.DecodeString(value)
	return err == nil && len(data) == size && hex.EncodeToString(data) == value
}
