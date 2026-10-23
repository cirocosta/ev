//go:build linux && amd64

package microvm

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
	"strings"

	"golang.org/x/sys/unix"
)

// TerminateOrphan forcibly stops only a process matching independently recorded
// identity and launch evidence. It waits for pidfd-confirmed death, not parent
// reaping. Errors never mean stopped. Success does not authorize disk reuse or
// endpoint deletion: the caller must separately verify ownership and disk locks.
// It does not depend on an API socket existing or responding.
func TerminateOrphan(
	ctx context.Context,
	expected ProcessIdentity,
	evidence RuntimeEvidence,
) error {
	if !expected.valid() || !evidence.valid() {
		return errors.New("microVM recovery requires recorded process and runtime identities")
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	fd, err := openProcess(expected.PID)
	if err != nil {
		return err
	}
	defer func() { _ = unix.Close(fd) }()
	if err := verifyOrphan(fd, expected, evidence); err != nil {
		return fmt.Errorf("refuse microVM process termination: %w", err)
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	if err := unix.PidfdSendSignal(fd, unix.SIGKILL, nil, 0); err != nil {
		return fmt.Errorf("terminate verified microVM process: %w", err)
	}
	return awaitProcessDeath(ctx, fd)
}

func verifyOrphan(fd int, expected ProcessIdentity, evidence RuntimeEvidence) error {
	identity, err := readProcessIdentity(expected.PID)
	if err != nil {
		return err
	}
	if identity != expected {
		return errors.New("recorded process identity does not match")
	}
	if err := verifyLaunch(expected.PID, evidence); err != nil {
		return err
	}
	for i, backing := range []FileIdentity{evidence.Root, evidence.Data} {
		if err := verifyDiskDescriptor(expected.PID, i+3, backing); err != nil {
			return err
		}
	}
	// a numeric proc path may have disappeared or been reused during reads;
	// only the still-live pidfd can fence those observations before signaling.
	return requireLive(fd)
}

func verifyLaunch(pid int, evidence RuntimeEvidence) error {
	data, err := readProc(procPath(pid, "cmdline"), 64<<10)
	if err != nil {
		return err
	}
	args := strings.Split(string(data), "\x00")
	if len(args) != 6 || args[0] == "" || args[1] != "--id" || args[2] != evidence.ID ||
		args[3] != "--api-sock" || args[4] != filepath.Join(evidence.Directory, "api") || args[5] != "" {
		return errors.New("process arguments do not match the recorded incarnation")
	}
	cwd, err := os.Readlink(procPath(pid, "cwd"))
	if err != nil {
		return err
	}
	if cwd != evidence.Directory {
		return errors.New("process directory does not match the recorded incarnation")
	}
	return nil
}

func verifyDiskDescriptor(pid, fd int, expected FileIdentity) error {
	identity, err := inspectFile(procPath(pid, "fd/"+strconv.Itoa(fd)))
	if err != nil {
		return err
	}
	if identity != expected {
		return errors.New("inherited disk descriptor does not match prepared storage")
	}
	data, err := readProc(procPath(pid, "fdinfo/"+strconv.Itoa(fd)), 16<<10)
	if err != nil {
		return err
	}
	if !lockedWritableDescriptor(string(data), expected) {
		return errors.New("inherited disk descriptor lacks its exclusive writable flock")
	}
	return nil
}

func lockedWritableDescriptor(info string, identity FileIdentity) bool {
	writable, locked := false, false
	for _, line := range strings.Split(info, "\n") {
		fields := strings.Fields(line)
		if len(fields) == 2 && fields[0] == "flags:" {
			flags, err := strconv.ParseUint(fields[1], 8, 64)
			writable = err == nil && flags&unix.O_ACCMODE == unix.O_RDWR
		}
		if len(fields) == 9 && fields[0] == "lock:" && fields[2] == "FLOCK" &&
			fields[3] == "ADVISORY" && fields[4] == "WRITE" && fields[7] == "0" && fields[8] == "EOF" {
			locked = lockBacking(fields[6], identity)
		}
	}
	return writable && locked
}

func lockBacking(text string, identity FileIdentity) bool {
	parts := strings.Split(text, ":")
	if len(parts) != 3 {
		return false
	}
	major, majorErr := strconv.ParseUint(parts[0], 16, 32)
	minor, minorErr := strconv.ParseUint(parts[1], 16, 32)
	inode, inodeErr := strconv.ParseUint(parts[2], 10, 64)
	if majorErr != nil || minorErr != nil || inodeErr != nil {
		return false
	}
	return uint32(major) == unix.Major(identity.Device) &&
		uint32(minor) == unix.Minor(identity.Device) && inode == identity.Inode
}

func (e RuntimeEvidence) valid() bool {
	return canonicalHex(e.ID, 16) && filepath.IsAbs(e.Directory) &&
		filepath.Clean(e.Directory) == e.Directory && !strings.ContainsRune(e.Directory, 0) &&
		e.Root.valid() && e.Data.valid() &&
		(e.Root.Device != e.Data.Device || e.Root.Inode != e.Data.Inode)
}

func requireLive(fd int) error {
	dead, err := processDead(fd, 0)
	if err != nil {
		return err
	}
	if dead {
		return errors.New("pinned microVM process has exited; verify retained disk ownership")
	}
	return nil
}

func processDead(fd, timeout int) (bool, error) {
	fds := []unix.PollFd{{Fd: int32(fd), Events: unix.POLLIN}}
	var err error
	for {
		_, err = unix.Poll(fds, timeout)
		if !errors.Is(err, unix.EINTR) {
			break
		}
	}
	if err != nil {
		return false, err
	}
	if fds[0].Revents&(unix.POLLERR|unix.POLLNVAL) != 0 {
		return false, errors.New("cannot determine pinned microVM process liveness")
	}
	return fds[0].Revents&(unix.POLLIN|unix.POLLHUP) != 0, nil
}

func awaitProcessDeath(ctx context.Context, fd int) error {
	for {
		if err := ctx.Err(); err != nil {
			return err
		}
		dead, err := processDead(fd, 10)
		if err != nil || dead {
			return err
		}
	}
}
