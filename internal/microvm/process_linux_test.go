//go:build linux && amd64

package microvm

import (
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"testing"
	"time"

	"golang.org/x/sys/unix"
)

const testID = "11111111111111111111111111111111"

func processConfig(t *testing.T) Config {
	t.Helper()
	dir, err := os.MkdirTemp("", "ev-vm-test-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(dir) })
	executable, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	script := filepath.Join(dir, "firecracker")
	quoted := "'" + strings.ReplaceAll(executable, "'", "'\\''") + "'"
	if err := os.WriteFile(
		script,
		[]byte("#!/bin/sh\nexec "+quoted+" -test.run=^TestFirecrackerHelper$ -- \"$@\"\n"),
		0o700,
	); err != nil {
		t.Fatal(err)
	}
	c := Config{
		ID:         testID,
		Executable: script,
		RuntimeDir: filepath.Join(dir, "runtime"),
		CPUs:       1,
		MemoryMiB:  128,
		RootDisk: filepath.Join(
			dir,
			"root",
		),
		DataDisk: filepath.Join(dir, "data"),
		Kernel:   filepath.Join(dir, "kernel"),
	}
	for _, path := range []string{c.RootDisk, c.DataDisk, c.Kernel} {
		if err := os.WriteFile(path, []byte(filepath.Base(path)), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	return c
}

// TestFirecrackerHelper runs in an owned subprocess with inherited descriptors.
// It exercises startup failures without requiring KVM in the ordinary suite.
func TestFirecrackerHelper(t *testing.T) {
	args := flag.Args()
	if len(args) != 4 || args[0] != "--id" || args[2] != "--api-sock" {
		t.Skip("subprocess only")
	}
	id, path := args[1], args[3]
	fmt.Printf("pid=%d\n", os.Getpid())
	if id == strings.Repeat("7", 32) {
		os.Exit(7)
	}
	l, err := net.Listen("unix", path)
	if err != nil {
		t.Fatal(err)
	}
	server := &http.Server{
		ReadHeaderTimeout: time.Second,
		Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if id == strings.Repeat("2", 32) {
				<-r.Context().Done()
				return
			}
			if r.URL.Path == "/" {
				info := instanceInfo{
					ID:      id,
					State:   "Not started",
					Version: Version,
					App:     "Firecracker",
				}
				if id == strings.Repeat("3", 32) {
					info.Version = "unexpected"
				}
				_ = json.NewEncoder(w).Encode(info)
				return
			}
			if id == strings.Repeat("4", 32) && r.URL.Path == "/drives/data" {
				w.WriteHeader(http.StatusBadRequest)
				return
			}
			w.WriteHeader(http.StatusNoContent)
		}),
	}
	if err := server.Serve(l); err != nil {
		t.Fatal(err)
	}
}

func TestRuntimeCancellationAndConcurrentClose(t *testing.T) {
	c := processConfig(t)
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	r, err := Start(ctx, c)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = r.Close() })
	if _, err := openRegular(c.DataDisk, true); !errors.Is(err, ErrDiskBusy) {
		t.Fatalf("live data disk not locked: %v", err)
	}
	if err := os.Rename(c.DataDisk, c.DataDisk+".retained"); err != nil {
		t.Fatal(err)
	}
	pinned, err := os.ReadFile(fmt.Sprintf("/proc/%d/fd/4", r.PID()))
	if err != nil || string(pinned) != "data" {
		t.Fatalf("inherited data handle: %q %v", pinned, err)
	}
	cancel()
	var wg sync.WaitGroup
	for range 8 {
		wg.Go(func() {
			if err := r.Close(); err != nil {
				t.Errorf("close: %v", err)
			}
		})
	}
	wg.Wait()
	select {
	case <-r.Done():
	default:
		t.Fatal("Close returned before reaping")
	}
	if _, err := os.Stat(r.Directory()); !os.IsNotExist(err) {
		t.Fatalf("runtime endpoints retained: %v", err)
	}
	file, err := openRegular(c.DataDisk+".retained", true)
	if err != nil {
		t.Fatal(err)
	}
	_ = file.Close()
}

func TestFailedStartJoinsAndReleases(t *testing.T) {
	for _, digit := range []string{"2", "3", "4", "7"} {
		t.Run(digit, func(t *testing.T) {
			c := processConfig(t)
			c.ID = strings.Repeat(digit, 32)
			log, err := os.Create(filepath.Join(filepath.Dir(c.DataDisk), "log"))
			if err != nil {
				t.Fatal(err)
			}
			defer func() { _ = log.Close() }()
			c.Log = log
			ctx, cancel := context.WithTimeout(t.Context(), 250*time.Millisecond)
			defer cancel()
			r, err := Start(ctx, c)
			if err == nil || r != nil {
				t.Fatalf("Start: %v %v", r, err)
			}
			if digit == "2" && !errors.Is(err, context.DeadlineExceeded) {
				t.Fatalf("lost timeout: %v", err)
			}
			if digit == "7" {
				var exit *exec.ExitError
				if !errors.As(err, &exit) || exit.ExitCode() != 7 {
					t.Fatalf("lost process failure: %v", err)
				}
			}
			for _, path := range []string{c.RootDisk, c.DataDisk} {
				f, err := openRegular(path, true)
				if err != nil {
					t.Fatal(err)
				}
				_ = f.Close()
			}
			if _, err := os.Stat(c.RuntimeDir); !os.IsNotExist(err) {
				t.Fatalf("failed startup leaked runtime directory: %v", err)
			}
			data, err := os.ReadFile(log.Name())
			if err != nil {
				t.Fatal(err)
			}
			pid, err := strconv.Atoi(strings.TrimSpace(strings.TrimPrefix(string(data), "pid=")))
			if err != nil {
				t.Fatalf("helper did not start: %q", data)
			}
			if err := unix.Kill(pid, 0); !errors.Is(err, unix.ESRCH) {
				t.Fatalf("child was not reaped: %v", err)
			}
		})
	}
}

func TestPreparedFilesCannotBeReplacedByMissingOrLinkedStorage(t *testing.T) {
	c := processConfig(t)
	if err := os.Remove(c.DataDisk); err != nil {
		t.Fatal(err)
	}
	if _, err := Start(t.Context(), c); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("missing disk: %v", err)
	}
	if _, err := os.Stat(c.DataDisk); !os.IsNotExist(err) {
		t.Fatal("missing disk recreated")
	}
	if err := os.Symlink(c.RootDisk, c.DataDisk); err != nil {
		t.Fatal(err)
	}
	if _, err := Start(t.Context(), c); err == nil {
		t.Fatal("symlink accepted")
	}
	if err := os.Remove(c.DataDisk); err != nil {
		t.Fatal(err)
	}
	if err := unix.Mkfifo(c.DataDisk, 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := Start(t.Context(), c); err == nil {
		t.Fatal("FIFO accepted")
	}
	if err := os.Remove(c.DataDisk); err != nil {
		t.Fatal(err)
	}
	if err := os.Link(c.RootDisk, c.DataDisk); err != nil {
		t.Fatal(err)
	}
	if _, err := Start(t.Context(), c); !errors.Is(err, ErrDiskBusy) {
		t.Fatalf("aliased writable disks: %v", err)
	}
}

func TestRuntimeRefusesExistingIncarnationDirectory(t *testing.T) {
	c := processConfig(t)
	if err := os.Mkdir(c.RuntimeDir, 0o700); err != nil {
		t.Fatal(err)
	}
	marker := filepath.Join(c.RuntimeDir, "owner")
	if err := os.WriteFile(marker, []byte("earlier incarnation"), 0o600); err != nil {
		t.Fatal(err)
	}
	r, err := Start(t.Context(), c)
	if r != nil || !errors.Is(err, os.ErrExist) {
		t.Fatalf("existing incarnation accepted: %v %v", r, err)
	}
	data, err := os.ReadFile(marker)
	if err != nil || string(data) != "earlier incarnation" {
		t.Fatalf("existing incarnation changed: %q %v", data, err)
	}
	f, err := openRegular(c.DataDisk, true)
	if err != nil {
		t.Fatal(err)
	}
	_ = f.Close()
}
