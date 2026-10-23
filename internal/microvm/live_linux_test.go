//go:build linux && amd64

package microvm

import (
	"bufio"
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"syscall"
	"testing"
	"time"

	"golang.org/x/sys/unix"
)

func liveConfig(t *testing.T) Config {
	t.Helper()
	assets := os.Getenv("EV_MICROVM_ASSETS")
	rootfs := os.Getenv("EV_MICROVM_ROOTFS")
	if assets == "" || rootfs == "" {
		t.Skip("set EV_MICROVM_ASSETS and EV_MICROVM_ROOTFS for real KVM verification")
	}
	verifyAsset(
		t,
		filepath.Join(assets, "firecracker.tgz"),
		"06094a1108ae9e82aa4c23a775aa92758f53f1175d422270d9d6162cb9ade558",
	)
	verifyAsset(
		t,
		filepath.Join(assets, "vmlinux"),
		"946e164b5a50675341a5d0a6ac2b516711806267ed0c73e17c6289c97aad81ea",
	)
	c := processConfig(t)
	c.Executable = filepath.Join(assets, "release-v1.17.0-x86_64", "firecracker-v1.17.0-x86_64")
	verifyAsset(t, c.Executable, "99ad0f5cd0514a88aad0e9ae8cfdb3cc3b4ab9d190e1194602406c786b5de7a5")
	c.Kernel = filepath.Join(assets, "vmlinux")
	copyImage(t, rootfs, c.RootDisk)
	data, err := os.OpenFile(c.DataDisk, os.O_RDWR, 0)
	if err != nil {
		t.Fatal(err)
	}
	if err := data.Truncate(32 << 20); err != nil {
		t.Fatal(err)
	}
	if err := data.Close(); err != nil {
		t.Fatal(err)
	}
	if out, err := exec.Command("mkfs.ext4", "-q", "-F", "-O", "^metadata_csum_seed,^orphan_file", c.DataDisk).
		CombinedOutput(); err != nil {
		t.Fatalf("format fixture data: %s: %v", out, err)
	}
	log, err := os.Create(filepath.Join(filepath.Dir(c.DataDisk), "serial.log"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = log.Close() })
	c.Log = log
	return c
}

func verifyAsset(t *testing.T, path, digest string) {
	t.Helper()
	file, err := os.Open(path)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = file.Close() }()
	hash := sha256.New()
	if _, err := io.Copy(hash, file); err != nil {
		t.Fatal(err)
	}
	if hex.EncodeToString(hash.Sum(nil)) != digest {
		t.Fatalf("unverified live fixture asset: %s", path)
	}
}

func copyImage(t *testing.T, source, dest string) {
	t.Helper()
	input, err := os.Open(source)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = input.Close() }()
	output, err := os.OpenFile(dest, os.O_WRONLY|os.O_TRUNC, 0)
	if err != nil {
		t.Fatal(err)
	}
	_, copyErr := io.Copy(output, input)
	if err := errors.Join(copyErr, output.Sync(), output.Close()); err != nil {
		t.Fatal(err)
	}
}

func awaitGuest(t *testing.T, c Config, runtime *Runtime, boots int) {
	t.Helper()
	awaitSerial(t, c, runtime, fmt.Sprintf("EV_MICROVM_READY %d", boots))
}

func awaitSerial(t *testing.T, c Config, runtime *Runtime, marker string) {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
	defer cancel()
	for {
		data, err := os.ReadFile(c.Log.Name())
		if err != nil {
			t.Fatal(err)
		}
		if strings.Contains(string(data), marker) {
			return
		}
		select {
		case <-runtime.Done():
			t.Fatalf("guest exited: %v\n%s", runtime.Wait(), data)
		case <-ctx.Done():
			t.Fatalf("guest not ready: %v\n%s", ctx.Err(), data)
		case <-time.After(20 * time.Millisecond):
		}
	}
}

func TestLiveVsockRoundTrip(t *testing.T) {
	c := liveConfig(t)
	r := startLive(t, c)
	awaitSerial(t, c, r, "EV_VSOCK_READY")
	conn, err := r.Dial(t.Context(), 8000)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = conn.Close() }()
	if err := conn.SetDeadline(time.Now().Add(3 * time.Second)); err != nil {
		t.Fatal(err)
	}
	hello := make([]byte, len("guest-vsock\n"))
	if _, err := io.ReadFull(conn, hello); err != nil || string(hello) != "guest-vsock\n" {
		t.Fatalf("guest greeting: %q %v", hello, err)
	}
	payload := bytes.Repeat([]byte("vsock payload\n"), 4096)
	if _, err := conn.Write(payload); err != nil {
		t.Fatal(err)
	}
	// Firecracker closes both guest directions on host write EOF. Consume
	// the framed response before closing, as HTTP and WebSocket clients do.
	data := make([]byte, len(payload))
	n, err := io.ReadFull(conn, data)
	if err != nil || !bytes.Equal(data, payload) {
		serial, _ := os.ReadFile(c.Log.Name())
		t.Fatalf(
			"vsock round trip: got %d, want %d bytes: %v\n%s",
			n,
			len(payload),
			err,
			serial,
		)
	}
}

func startLive(t *testing.T, c Config) *Runtime {
	t.Helper()
	r, err := Start(t.Context(), c)
	if err != nil {
		data, _ := os.ReadFile(c.Log.Name())
		t.Fatalf("start: %v\n%s", err, data)
	}
	t.Cleanup(func() {
		if err := r.Close(); err != nil {
			t.Error(err)
		}
	})
	return r
}

func TestLiveIndependentDisksAndResume(t *testing.T) {
	first, second := liveConfig(t), liveConfig(t)
	second.ID = strings.Repeat("2", 32)
	a, b := startLive(t, first), startLive(t, second)
	awaitGuest(t, first, a, 1)
	awaitGuest(t, second, b, 1)
	if err := a.Close(); err != nil {
		t.Fatal(err)
	}
	first.ID = strings.Repeat("3", 32)
	first.RuntimeDir += "-restart"
	a = startLive(t, first)
	awaitGuest(t, first, a, 2)
	if data, _ := os.ReadFile(
		second.Log.Name(),
	); strings.Contains(
		string(data),
		"EV_MICROVM_READY 2",
	) {
		t.Fatal("resuming first machine changed sibling storage")
	}
	t.Log("two live guests have separate disks; retained data survives a new incarnation")
}

// TestLiveSupervisorDeath delegates subreaper state to a separate test process.
// This prevents a test from changing adoption policy for other package tests.
func TestLiveSupervisorDeath(t *testing.T) {
	c := liveConfig(t)
	configPath := filepath.Join(filepath.Dir(c.DataDisk), "config.json")
	data, err := json.Marshal(c)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(configPath, data, 0o600); err != nil {
		t.Fatal(err)
	}
	cmd := exec.Command(os.Args[0], "-test.run=^TestReaperHelper$", "--", configPath)
	if out, err := runProcessGroup(t, cmd, 30*time.Second); err != nil {
		t.Fatalf("supervisor death: %v\n%s", err, out)
	} else {
		t.Log(string(out))
	}
}

func TestLiveTimeoutBeforeReadiness(t *testing.T) {
	c := liveConfig(t)
	path := filepath.Join(filepath.Dir(c.DataDisk), "config.json")
	data, err := json.Marshal(c)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, data, 0o600); err != nil {
		t.Fatal(err)
	}
	cmd := exec.Command(os.Args[0], "-test.run=^TestSupervisorHelper$", "--", path, "stall")
	out, err := runProcessGroup(t, cmd, 3*time.Second)
	if !errors.Is(err, context.DeadlineExceeded) ||
		!strings.Contains(string(out), "EV_MICROVM_STALLED") {
		t.Fatalf("helper did not stall after boot: %s: %v", out, err)
	}
	awaitDiskReleased(t, c.DataDisk)
}

func awaitDiskReleased(t *testing.T, path string) {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 2*time.Second)
	defer cancel()
	for {
		f, err := openRegular(path, true)
		if err == nil {
			_ = f.Close()
			return
		}
		if !errors.Is(err, ErrDiskBusy) {
			t.Fatal(err)
		}
		select {
		case <-ctx.Done():
			t.Fatal("timed out helper left a live disk writer")
		case <-time.After(10 * time.Millisecond):
		}
	}
}

// runProcessGroup keeps the group leader unreaped until every descendant has
// been killed. This prevents PID reuse during cleanup, even if a helper exits
// before it reports its Firecracker child. Output uses a file, never a pipe
// that an orphan could keep open after the test's deadline.
func runProcessGroup(t *testing.T, cmd *exec.Cmd, timeout time.Duration) ([]byte, error) {
	t.Helper()
	output, err := os.CreateTemp(t.TempDir(), "output-")
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = output.Close() }()
	cmd.Stdout, cmd.Stderr = output, output
	cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	if err := cmd.Start(); err != nil {
		return nil, err
	}
	ctx, cancel := context.WithTimeout(t.Context(), timeout)
	defer cancel()
	waitErr := awaitUnreaped(ctx, cmd.Process.Pid)
	killErr := unix.Kill(-cmd.Process.Pid, unix.SIGKILL)
	err = errors.Join(waitErr, killErr, cmd.Wait())
	data, readErr := os.ReadFile(output.Name())
	return data, errors.Join(err, readErr)
}

func awaitUnreaped(ctx context.Context, pid int) error {
	ticker := time.NewTicker(10 * time.Millisecond)
	defer ticker.Stop()
	for {
		var info unix.Siginfo
		err := unix.Waitid(unix.P_PID, pid, &info, unix.WEXITED|unix.WNOHANG|unix.WNOWAIT, nil)
		if err != nil && !errors.Is(err, unix.EINTR) {
			return err
		}
		if info.Signo != 0 {
			return nil
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-ticker.C:
		}
	}
}

func TestReaperHelper(t *testing.T) {
	if len(flag.Args()) != 1 {
		t.Skip("subprocess only")
	}
	if err := unix.Prctl(unix.PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0); err != nil {
		t.Fatal(err)
	}
	c := readLiveConfig(t, flag.Args()[0])
	cmd := exec.Command(os.Args[0], "-test.run=^TestSupervisorHelper$", "--", flag.Args()[0])
	out, err := cmd.StdoutPipe()
	if err != nil {
		t.Fatal(err)
	}
	cmd.Stderr = os.Stderr
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = cmd.Process.Kill(); _ = cmd.Wait() })
	scan := bufio.NewScanner(out)
	if !scan.Scan() {
		t.Fatalf("supervisor readiness missing: %v", scan.Err())
	}
	parts := strings.Fields(scan.Text())
	if len(parts) != 3 || parts[0] != "EV_MICROVM_PROCESS" {
		t.Fatalf("unexpected supervisor response: %s", scan.Text())
	}
	pid, err := strconv.Atoi(parts[1])
	if err != nil {
		t.Fatal(err)
	}
	child, err := os.FindProcess(pid)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		_ = cmd.Process.Kill()
		_ = cmd.Wait()
		_ = child.Kill()
		_, _ = child.Wait()
		_ = removeEndpoints(parts[2])
	})
	if err := cmd.Process.Kill(); err != nil {
		t.Fatal(err)
	}
	_ = cmd.Wait()
	awaitOrphanWrite(t, c)
	api := newAPI(filepath.Join(parts[2], "api"))
	defer api.client.CloseIdleConnections()
	info, err := api.info(t.Context())
	if err != nil || info.ID != c.ID || info.State != "Running" {
		t.Fatalf("child did not survive supervisor: %+v %v", info, err)
	}
	if f, err := openRegular(c.DataDisk, true); !errors.Is(err, ErrDiskBusy) {
		if f != nil {
			_ = f.Close()
		}
		t.Fatalf("live orphan lost data lock: %v", err)
	}
	if err := child.Kill(); err != nil {
		t.Fatal(err)
	}
	if _, err := child.Wait(); err != nil {
		t.Fatal(err)
	}
	f, err := openRegular(c.DataDisk, true)
	if err != nil {
		t.Fatalf("reaped child retained data lock: %v", err)
	}
	_ = f.Close()
	t.Log("supervisor killed; live child retained disk lock; reaped child released it")
}

func awaitOrphanWrite(t *testing.T, c Config) {
	t.Helper()
	path := filepath.Join(filepath.Dir(c.DataDisk), "serial.log")
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	before := strings.Count(string(data), "EV_MICROVM_WRITE ")
	ctx, cancel := context.WithTimeout(t.Context(), 2*time.Second)
	defer cancel()
	for {
		data, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		if strings.Count(string(data), "EV_MICROVM_WRITE ") > before {
			return
		}
		select {
		case <-ctx.Done():
			t.Fatal("guest stopped writing after supervisor death")
		case <-time.After(10 * time.Millisecond):
		}
	}
}

func TestSupervisorHelper(t *testing.T) {
	if len(flag.Args()) != 1 && len(flag.Args()) != 2 {
		t.Skip("subprocess only")
	}
	c := readLiveConfig(t, flag.Args()[0])
	log, err := os.OpenFile(
		filepath.Join(filepath.Dir(c.DataDisk), "serial.log"),
		os.O_WRONLY|os.O_APPEND,
		0,
	)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = log.Close() }()
	c.Log = log
	r := startLive(t, c)
	if len(flag.Args()) == 2 {
		fmt.Println("EV_MICROVM_STALLED")
		<-r.Done()
		return
	}
	awaitGuest(t, c, r, 1)
	fmt.Printf("EV_MICROVM_PROCESS %d %s\n", r.PID(), r.Directory())
	<-r.Done()
}

func readLiveConfig(t *testing.T, path string) Config {
	t.Helper()
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	var c Config
	if err := json.Unmarshal(data, &c); err != nil {
		t.Fatal(err)
	}
	return c
}
