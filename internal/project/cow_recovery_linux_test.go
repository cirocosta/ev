//go:build linux && cowexperiment

package project

import (
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"testing"
	"time"

	containerd "github.com/containerd/containerd/v2/client"
	"github.com/containerd/containerd/v2/core/leases"
	"github.com/containerd/containerd/v2/core/mount"
	"github.com/containerd/containerd/v2/core/snapshots"
	"github.com/containerd/containerd/v2/pkg/namespaces"
	"github.com/containerd/errdefs"
)

var cowCrashPhases = []string{
	"prepare",
	"mount",
	"populate",
	"sync",
	"unmount",
	"commit",
	"lease_attach",
	"lease_transfer",
	"readiness",
	"deletion",
	"acknowledgement",
}

// TestCOWCrashActor is a subprocess entry point. Exit bypasses every Go cleanup;
// the parent owns the namespace, lease and mountpoint before starting it.
func TestCOWCrashActor(t *testing.T) {
	phase := os.Getenv("EV_COW_ACTOR_PHASE")
	if phase == "" {
		t.Skip("subprocess entry point")
	}
	if os.Getenv("EV_COW_EXPERIMENT") != "1" || os.Geteuid() != 0 {
		t.Fatal("actor requires the privileged experiment")
	}
	ctx, cancel := context.WithTimeout(
		namespaces.WithNamespace(context.Background(), os.Getenv("EV_COW_ACTOR_NAMESPACE")),
		time.Minute,
	)
	defer cancel()
	ctx = leases.WithLease(ctx, "experiment")
	address := os.Getenv("EV_COW_ADDRESS")
	if address == "" {
		address = "/run/containerd/containerd.sock"
	}
	c, err := containerd.New(address)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = c.Close() }()
	snaps := c.SnapshotService("overlayfs")
	check := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	stop := func(at string) {
		if phase == at {
			os.Exit(73)
		}
	}
	path := os.Getenv("EV_COW_ACTOR_MOUNT")
	_, err = snaps.Prepare(ctx, "interrupted", "base")
	check(err)
	stop("prepare")
	mounts, err := snaps.Mounts(ctx, "interrupted")
	check(err)
	check(mount.All(mounts, path))
	stop("mount")
	check(os.WriteFile(filepath.Join(path, "file"), []byte("dirty retained"), 0o600))
	stop("populate")
	check(syncTree(path))
	stop("sync")
	check(mount.UnmountAll(path, 0))
	stop("unmount")
	check(snaps.Commit(ctx, "published", "interrupted"))
	stop("commit")
	retained, err := c.LeasesService().Create(ctx, leases.WithID("retained"))
	check(err)
	check(
		c.LeasesService().
			AddResource(ctx, retained, leases.Resource{Type: "snapshots/overlayfs", ID: "published"}),
	)
	stop("lease_attach")
	check(c.LeasesService().Delete(ctx, leases.Lease{ID: "experiment"}, leases.SynchronousDelete))
	stop("lease_transfer")
	ctx = leases.WithLease(ctx, retained.ID)
	_, err = snaps.Prepare(ctx, "ready", "published")
	check(err)
	mounts, err = snaps.Mounts(ctx, "ready")
	check(err)
	check(mount.All(mounts, path))
	check(os.WriteFile(filepath.Join(path, "file"), []byte("ready dirty"), 0o600))
	check(syncTree(path))
	check(mount.UnmountAll(path, 0))
	stop("readiness")
	check(snaps.Remove(ctx, "ready"))
	stop("deletion")
	check(c.LeasesService().Delete(ctx, retained, leases.SynchronousDelete))
	stop("acknowledgement")
	t.Fatalf("unknown crash phase %q", phase)
}

func TestCOWInterruptedLifecycle(t *testing.T) {
	for index, phase := range cowCrashPhases {
		t.Run(phase, func(t *testing.T) { testCOWInterruptedLifecycle(t, index, phase) })
	}
}

func testCOWInterruptedLifecycle(t *testing.T, index int, phase string) {
	l := newCOWLab(t)
	l.prepare("seed", "")
	path, unmount := l.mounted("seed")
	l.check(os.WriteFile(filepath.Join(path, "file"), []byte("original"), 0o600))
	l.check(syncTree(path))
	unmount()
	l.check(l.snaps.Commit(l.ctx, "base", "seed"))
	actorMount, err := os.MkdirTemp("", "ev-cow-crash-")
	l.check(err)
	t.Cleanup(func() {
		if err := mount.UnmountAll(actorMount, 0); err != nil {
			l.cleanupFailed = true
			t.Error(err)
			return
		}
		if err := os.Remove(actorMount); err != nil {
			t.Error(err)
		}
	})
	binary, err := os.Executable()
	l.check(err)
	cmd := exec.CommandContext(l.ctx, binary, "-test.run=^TestCOWCrashActor$", "-test.v")
	cmd.Env = append(
		os.Environ(),
		"EV_COW_ACTOR_PHASE="+phase,
		"EV_COW_ACTOR_NAMESPACE="+l.ns,
		"EV_COW_ACTOR_MOUNT="+actorMount,
	)
	output, err := cmd.CombinedOutput()
	var exited *exec.ExitError
	if !errors.As(err, &exited) || exited.ExitCode() != 73 {
		t.Fatalf("actor did not reach %s: %v\n%s", phase, err, output)
	}
	l.check(mount.UnmountAll(actorMount, 0))
	// reconnect through a fresh client; this is process failure, not daemon or
	// power-loss recovery. Backend inventory is evidence, not session authority.
	address := os.Getenv("EV_COW_ADDRESS")
	if address == "" {
		address = "/run/containerd/containerd.sock"
	}
	c, err := containerd.New(address)
	l.check(err)
	defer func() { _ = c.Close() }()
	snaps := c.SnapshotService("overlayfs")
	if index == len(cowCrashPhases)-1 {
		for _, key := range []string{"base", "published", "ready", "interrupted"} {
			assertCOWMissing(l.ctx, t, snaps, key)
		}
		return
	}
	key, want := "interrupted", "original"
	if index >= 2 {
		want = "dirty retained"
	}
	if index >= 5 {
		key = "published"
		assertCOWMissing(l.ctx, t, snaps, "interrupted")
	}
	info, err := snaps.Stat(l.ctx, key)
	l.check(err)
	if info.Parent != "base" {
		t.Fatalf("unexpected recovery parent %q", info.Parent)
	}
	if index >= 7 {
		l.ctx = leases.WithLease(l.ctx, "retained")
	}
	if index >= 5 {
		_, err := snaps.View(l.ctx, "recovery-view", key)
		l.check(err)
		key = "recovery-view"
	}
	recovered, done := l.mounted(key)
	assertCOWFile(t, recovered, "file", want)
	done()
	if phase == "readiness" {
		recovered, done = l.mounted("ready")
		assertCOWFile(t, recovered, "file", "ready dirty")
		done()
	}
	if phase == "deletion" {
		assertCOWMissing(l.ctx, t, snaps, "ready")
	}
	t.Logf("reconciled process exit after %s without rebuilding retained storage", phase)
}

func assertCOWMissing(ctx context.Context, t *testing.T, snaps snapshots.Snapshotter, key string) {
	t.Helper()
	if _, err := snaps.Stat(ctx, key); !errdefs.IsNotFound(err) {
		t.Fatalf("snapshot %s should be absent: %v", key, err)
	}
}

// TestCOWMissingReadyStorage never replaces a previously ready workspace.
func TestCOWMissingReadyStorage(t *testing.T) {
	l := newCOWLab(t)
	l.prepare("ready", "")
	path, done := l.mounted("ready")
	l.check(os.WriteFile(filepath.Join(path, "file"), []byte("user data"), 0o600))
	l.check(syncTree(path))
	done()
	l.check(l.snaps.Remove(l.ctx, "ready"))
	_, err := l.snaps.Mounts(l.ctx, "ready")
	if !errdefs.IsNotFound(err) {
		t.Fatalf("missing ready storage was not unavailable: %v", err)
	}
	assertCOWMissing(l.ctx, t, l.snaps, "ready")
	fmt.Println("COW_RECOVERY missing_ready=unavailable replacement=false")
}
