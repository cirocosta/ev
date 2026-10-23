//go:build linux && amd64

package microvm

import (
	"bufio"
	"context"
	"errors"
	"flag"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"

	"golang.org/x/sys/unix"
)

func processFixture(t *testing.T, lock bool) (*exec.Cmd, ProcessIdentity, RuntimeEvidence) {
	t.Helper()
	c := processConfig(t)
	if err := os.Mkdir(c.RuntimeDir, 0o700); err != nil {
		t.Fatal(err)
	}
	binary := buildProcessFixture(t, c)
	var files []*os.File
	for _, path := range []string{c.RootDisk, c.DataDisk} {
		file, err := os.OpenFile(path, os.O_RDWR, 0)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = file.Close() })
		if lock {
			if err := unix.Flock(int(file.Fd()), unix.LOCK_EX|unix.LOCK_NB); err != nil {
				t.Fatal(err)
			}
		}
		files = append(files, file)
	}
	input, keepAlive, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = input.Close(); _ = keepAlive.Close() })
	cmd := exec.Command(binary, "--id", c.ID, "--api-sock", filepath.Join(c.RuntimeDir, "api"))
	cmd.Dir, cmd.ExtraFiles, cmd.Stdin = c.RuntimeDir, files, input
	ready, err := cmd.StdoutPipe()
	if err != nil {
		t.Fatal(err)
	}
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = cmd.Process.Kill(); _ = cmd.Wait() })
	if line, err := bufio.NewReader(ready).ReadString('\n'); err != nil || line != "ready\n" {
		t.Fatalf("fixture readiness: %q %v", line, err)
	}
	for _, file := range files {
		_ = file.Close()
	}
	identity, err := ObserveProcess(cmd.Process.Pid)
	if err != nil {
		t.Fatal(err)
	}
	root, err := inspectFile(c.RootDisk)
	if err != nil {
		t.Fatal(err)
	}
	data, err := inspectFile(c.DataDisk)
	if err != nil {
		t.Fatal(err)
	}
	return cmd, identity, RuntimeEvidence{ID: c.ID, Directory: c.RuntimeDir, Root: root, Data: data}
}

func TestVerifiedProcessTermination(t *testing.T) {
	cmd, identity, evidence := processFixture(t, true)
	ctx, cancel := context.WithTimeout(t.Context(), time.Second)
	defer cancel()
	if err := TerminateOrphan(ctx, identity, evidence); err != nil {
		t.Fatal(err)
	}
	if err := cmd.Wait(); err == nil {
		t.Fatal("forced termination reported a clean process exit")
	}
	if _, err := ObserveProcess(identity.PID); err == nil {
		t.Fatal("reaped process still observed as live")
	}
}

func TestProcessRecoveryMismatchDoesNotSignal(t *testing.T) {
	cmd, identity, evidence := processFixture(t, true)
	for _, test := range []struct {
		name string
		edit func(*ProcessIdentity, *RuntimeEvidence)
	}{
		{"boot", func(p *ProcessIdentity, _ *RuntimeEvidence) { p.BootID = "00000000-0000-0000-0000-000000000001" }},
		{"start", func(p *ProcessIdentity, _ *RuntimeEvidence) { p.StartTicks++ }},
		{"executable", func(p *ProcessIdentity, _ *RuntimeEvidence) { p.Executable.Inode++ }},
		{"incarnation", func(_ *ProcessIdentity, e *RuntimeEvidence) { e.ID = strings.Repeat("2", 32) }},
		{"directory", func(_ *ProcessIdentity, e *RuntimeEvidence) { e.Directory += "-foreign" }},
		{"disk", func(_ *ProcessIdentity, e *RuntimeEvidence) { e.Data.Inode++ }},
	} {
		t.Run(test.name, func(t *testing.T) {
			p, e := identity, evidence
			test.edit(&p, &e)
			if err := TerminateOrphan(t.Context(), p, e); err == nil {
				t.Fatal("mismatched identity authorized termination")
			}
			observed, err := ObserveProcess(cmd.Process.Pid)
			if err != nil || observed != identity {
				t.Fatalf("refusal signaled the task: %+v %v", observed, err)
			}
		})
	}
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	if err := TerminateOrphan(ctx, identity, evidence); !errors.Is(err, context.Canceled) {
		t.Fatalf("cancellation lost: %v", err)
	}
	if _, err := ObserveProcess(cmd.Process.Pid); err != nil {
		t.Fatal("cancellation signaled the task")
	}
}

func TestProcessRecoveryRequiresInheritedLock(t *testing.T) {
	cmd, identity, evidence := processFixture(t, false)
	if err := TerminateOrphan(t.Context(), identity, evidence); err == nil {
		t.Fatal("unlocked disk descriptors authorized termination")
	}
	if _, err := ObserveProcess(cmd.Process.Pid); err != nil {
		t.Fatal("lock refusal signaled the task")
	}
}

func TestProcessRecoveryRejectsSeparatelyLockedDescriptions(t *testing.T) {
	cmd, identity, evidence := processFixture(t, false)
	for _, name := range []string{"root", "data"} {
		file, err := os.OpenFile(
			filepath.Join(filepath.Dir(evidence.Directory), name),
			os.O_RDWR,
			0,
		)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = file.Close() })
		if err := unix.Flock(int(file.Fd()), unix.LOCK_EX|unix.LOCK_NB); err != nil {
			t.Fatal(err)
		}
	}
	if err := TerminateOrphan(t.Context(), identity, evidence); err == nil {
		t.Fatal("another open description's lock authorized termination")
	}
	if _, err := ObserveProcess(cmd.Process.Pid); err != nil {
		t.Fatal("foreign lock refusal signaled the task")
	}
}

func TestProcessStatNameDoesNotShiftIdentity(t *testing.T) {
	fields := append([]string{"S"}, strings.Fields(strings.Repeat("0 ", 18))...)
	fields = append(fields, "12345")
	stat := "42 (task ) with\nparentheses ()) " + strings.Join(fields, " ")
	if ticks, err := processStartTicks(stat, 42); err != nil || ticks != 12345 {
		t.Fatalf("start identity: %d %v", ticks, err)
	}
	if _, err := processStartTicks(stat, 43); err == nil {
		t.Fatal("mismatched process stat accepted")
	}
}

func TestDescriptorEvidenceRequiresWholeFileFlock(t *testing.T) {
	identity := FileIdentity{Device: unix.Mkdev(8, 1), Inode: 123, Size: 10}
	valid := "flags:\t0100002\nlock:\t1: FLOCK ADVISORY WRITE 99 08:01:123 0 EOF\n"
	if !lockedWritableDescriptor(valid, identity) {
		t.Fatal("inherited lock with different original owner PID rejected")
	}
	for _, invalid := range []string{
		strings.ReplaceAll(valid, "WRITE", "READ"),
		strings.ReplaceAll(valid, "FLOCK", "POSIX"),
		strings.ReplaceAll(valid, "0 EOF", "1 EOF"),
		strings.ReplaceAll(valid, "0100002", "0100000"),
		strings.ReplaceAll(valid, "08:01:123", "08:01:124"),
	} {
		if lockedWritableDescriptor(invalid, identity) {
			t.Fatalf("unsafe descriptor accepted: %q", invalid)
		}
	}
}

func TestProcessIdentityRejectsInvalidPID(t *testing.T) {
	for _, pid := range []int{0, -1, 1 << 32} {
		if _, err := ObserveProcess(pid); err == nil {
			t.Fatal("invalid PID accepted: " + strconv.Itoa(pid))
		}
	}
}

// TestInheritedLockAfterOwnerExit isolates subreaper policy in a helper process.
func TestInheritedLockAfterOwnerExit(t *testing.T) {
	cmd := exec.Command(os.Args[0], "-test.run=^TestLockOwnerExitHelper$", "--", "owner-exit")
	if out, err := runProcessGroup(t, cmd, 10*time.Second); err != nil {
		t.Fatalf("inherited lock recovery: %s: %v", out, err)
	}
}

func TestLockOwnerExitHelper(t *testing.T) {
	if len(flag.Args()) != 1 || flag.Args()[0] != "owner-exit" {
		t.Skip("subprocess only")
	}
	if err := unix.Prctl(unix.PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0); err != nil {
		t.Fatal(err)
	}
	c := processConfig(t)
	if err := os.Mkdir(c.RuntimeDir, 0o700); err != nil {
		t.Fatal(err)
	}
	var files []*os.File
	for _, path := range []string{c.RootDisk, c.DataDisk} {
		file, err := os.OpenFile(path, os.O_RDWR, 0)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = file.Close() })
		files = append(files, file)
	}
	input, keepAlive, err := os.Pipe()
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = input.Close(); _ = keepAlive.Close() })
	cmd := exec.Command(
		buildProcessFixture(t, c),
		"--id",
		c.ID,
		"--api-sock",
		filepath.Join(c.RuntimeDir, "api"),
	)
	cmd.Dir, cmd.ExtraFiles, cmd.Stdin = c.RuntimeDir, files, input
	cmd.Env = append(os.Environ(), "EV_MICROVM_LOCK_OWNER=1")
	out, err := cmd.Output()
	if err != nil {
		t.Fatalf("lock owner: %s: %v", out, err)
	}
	pid, err := strconv.Atoi(strings.TrimSpace(string(out)))
	if err != nil {
		t.Fatal(err)
	}
	child, err := os.FindProcess(pid)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = child.Kill(); _, _ = child.Wait() })
	for _, file := range files {
		_ = file.Close()
	}
	identity, err := ObserveProcess(pid)
	if err != nil {
		t.Fatal(err)
	}
	root, err := inspectFile(c.RootDisk)
	if err != nil {
		t.Fatal(err)
	}
	data, err := inspectFile(c.DataDisk)
	if err != nil {
		t.Fatal(err)
	}
	evidence := RuntimeEvidence{ID: c.ID, Directory: c.RuntimeDir, Root: root, Data: data}
	if err := TerminateOrphan(t.Context(), identity, evidence); err != nil {
		t.Fatalf("original lock owner exited but inherited proof failed: %v", err)
	}
	if _, err := child.Wait(); err != nil {
		t.Fatal(err)
	}
}

func buildProcessFixture(t *testing.T, c Config) string {
	t.Helper()
	binary := filepath.Join(filepath.Dir(c.RootDisk), "process-hold")
	if out, err := exec.Command("go", "build", "-o", binary, "./testdata/process-hold").
		CombinedOutput(); err != nil {
		t.Fatalf("build process fixture: %s: %v", out, err)
	}
	return binary
}
