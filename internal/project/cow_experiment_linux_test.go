//go:build linux && cowexperiment

package project

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"testing"
	"time"

	containerd "github.com/containerd/containerd/v2/client"
	"github.com/containerd/containerd/v2/core/leases"
	"github.com/containerd/containerd/v2/core/mount"
	"github.com/containerd/containerd/v2/core/snapshots"
	"github.com/containerd/containerd/v2/pkg/namespaces"
	"github.com/containerd/errdefs"
	"golang.org/x/sys/unix"

	"github.com/cirocosta/ev/internal/event"
)

// cowLab deliberately remains a test harness: backend retention alone cannot
// implement session ownership, safe concurrent release or a security boundary.
type cowLab struct {
	t             *testing.T
	client        *containerd.Client
	ctx           context.Context
	snaps         snapshots.Snapshotter
	lease         leases.Lease
	ns            string
	cleanupFailed bool
}

func newCOWLab(t *testing.T) *cowLab {
	address := os.Getenv("EV_COW_ADDRESS")
	if address == "" {
		address = "/run/containerd/containerd.sock"
	}
	return newCOWLabAt(t, address)
}

func newCOWLabAt(t *testing.T, address string) *cowLab {
	t.Helper()
	if os.Getenv("EV_COW_EXPERIMENT") != "1" {
		t.Skip("set EV_COW_EXPERIMENT=1 in a disposable Linux worker")
	}
	if os.Geteuid() != 0 {
		t.Fatal("COW experiment needs root inside a disposable Linux worker")
	}
	if !filepath.IsAbs(address) {
		t.Fatal("the experiment requires a local containerd Unix socket")
	}
	c, err := containerd.New(address)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = c.Close() })
	var nonce [16]byte
	if _, err := rand.Read(nonce[:]); err != nil {
		t.Fatal(err)
	}
	ns := "ev-cow-" + hex.EncodeToString(nonce[:])
	ctx, cancel := context.WithTimeout(
		namespaces.WithNamespace(context.Background(), ns),
		5*time.Minute,
	)
	t.Cleanup(cancel)
	if err := c.NamespaceService().Create(ctx, ns, nil); err != nil {
		t.Fatal(err)
	}
	lab := &cowLab{t: t, client: c, ctx: ctx, ns: ns, snaps: c.SnapshotService("overlayfs")}
	t.Cleanup(lab.cleanup)
	lab.verifyFilesystems()
	lab.lease = lab.newLease("experiment")
	lab.ctx = leases.WithLease(ctx, lab.lease.ID)
	return lab
}

func (l *cowLab) verifyFilesystems() {
	l.t.Helper()
	response, err := l.client.IntrospectionService().Plugins(l.ctx, "id==overlayfs")
	l.check(err)
	root := ""
	for _, plugin := range response.Plugins {
		if plugin.Type == "io.containerd.snapshotter.v1" && plugin.ID == "overlayfs" {
			root = plugin.Exports["root"]
		}
	}
	if !filepath.IsAbs(root) {
		l.t.Fatal("containerd did not report an absolute OverlayFS root")
	}
	for _, path := range []string{root, os.TempDir()} {
		var stat unix.Statfs_t
		l.check(unix.Statfs(path, &stat))
		if stat.Type != unix.EXT4_SUPER_MAGIC {
			l.t.Fatalf("%s is not ext4", path)
		}
		data, err := json.Marshal(
			map[string]any{
				"path":             path,
				"filesystem":       "ext4",
				"available_bytes":  stat.Bavail * uint64(stat.Bsize),
				"available_inodes": stat.Ffree,
			},
		)
		l.check(err)
		fmt.Printf("COW_FILESYSTEM %s\n", data)
	}
}

func (l *cowLab) check(err error) {
	l.t.Helper()
	if err != nil {
		l.t.Fatal(err)
	}
}

func (l *cowLab) newLease(id string) leases.Lease {
	l.t.Helper()
	lease, err := l.client.LeasesService().Create(l.ctx, leases.WithID(id))
	l.check(err)
	if _, expires := lease.Labels["containerd.io/gc.expire"]; expires {
		l.t.Fatal("durable retention must not expire")
	}
	return lease
}

func (l *cowLab) protect(lease leases.Lease, key string) {
	l.t.Helper()
	l.check(l.client.LeasesService().AddResource(l.ctx, lease, leases.Resource{
		Type: "snapshots/overlayfs", ID: key,
	}))
}

func (l *cowLab) dropLease(lease leases.Lease) {
	l.t.Helper()
	l.check(l.client.LeasesService().Delete(l.ctx, lease, leases.SynchronousDelete))
}

func (l *cowLab) prepare(key, parent string) {
	l.t.Helper()
	_, err := l.snaps.Prepare(l.ctx, key, parent)
	l.check(err)
}

func (l *cowLab) mounted(key string) (string, func()) {
	l.t.Helper()
	// never put a mount beneath t.TempDir: failed unmount must not let its
	// recursive cleanup traverse the backing snapshot.
	path, err := os.MkdirTemp("", "ev-cow-mount-")
	l.check(err)
	mounted := false
	l.t.Cleanup(func() {
		if mounted {
			if err := mount.UnmountAll(path, 0); err != nil {
				l.cleanupFailed = true
				l.t.Errorf("mount retained at %s: %v", path, err)
				return
			}
		}
		if err := os.Remove(path); err != nil {
			l.t.Errorf("remove empty mountpoint %s: %v", path, err)
		}
	})
	mounts, err := l.snaps.Mounts(l.ctx, key)
	l.check(err)
	mounted = true
	l.check(mount.All(mounts, path))
	return path, func() {
		l.t.Helper()
		l.check(mount.UnmountAll(path, 0))
		mounted = false
	}
}

func (l *cowLab) stat(key string, kind snapshots.Kind, parent string) {
	l.t.Helper()
	info, err := l.snaps.Stat(l.ctx, key)
	l.check(err)
	if info.Kind != kind || info.Parent != parent {
		l.t.Fatalf("snapshot %s: kind %v parent %q", key, info.Kind, info.Parent)
	}
}

func (l *cowLab) cleanup() {
	if l.cleanupFailed {
		l.t.Errorf("retain namespace %s and leases after incomplete runtime cleanup", l.ns)
		return
	}
	// this namespace was exclusively created by this test. Never infer
	// ownership of an existing namespace from labels or writable files.
	ctx, cancel := context.WithTimeout(
		namespaces.WithNamespace(context.Background(), l.ns),
		30*time.Second,
	)
	defer cancel()
	ls, err := l.client.LeasesService().List(ctx)
	if err != nil {
		l.cleanupFailed = true
		l.t.Errorf("retain namespace %s after failed inventory: %v", l.ns, err)
		return
	}
	for _, lease := range ls {
		if err := l.client.LeasesService().
			Delete(ctx, lease, leases.SynchronousDelete); err != nil {
			l.cleanupFailed = true
			l.t.Errorf("cleanup lease in %s: %v", l.ns, err)
			return
		}
	}
	if err := l.client.NamespaceService().Delete(ctx, l.ns); err != nil {
		l.cleanupFailed = true
		l.t.Errorf("retain nonempty namespace %s: %v", l.ns, err)
	}
}

func (l *cowLab) base(p *Provisioner, w *event.WorkspaceIntent, commit string) string {
	l.t.Helper()
	key := "base-" + RecipeKey(w, commit)
	l.prepare("staging", "")
	path, unmount := l.mounted("staging")
	l.check(p.build(l.ctx, w, commit, path))
	// a source base has no allocation's task ref or mutable owner record.
	// leave HEAD detached until a child creates its own task branch.
	l.check(os.WriteFile(filepath.Join(path, ".git", "HEAD"), []byte(commit+"\n"), 0o600))
	_, err := fixedGit(l.ctx, path, "update-ref", "-d", "refs/heads/"+w.Branch)
	l.check(err)
	l.check(os.Remove(ownerPath(path)))
	l.check(os.RemoveAll(filepath.Join(path, ".git", "logs")))
	l.check(syncTree(path))
	unmount()
	l.check(l.snaps.Commit(l.ctx, key, "staging"))
	l.stat(key, snapshots.KindCommitted, "")
	return key
}

func TestCOWPrivateGitAndDirtyResume(t *testing.T) {
	l := newCOWLab(t)
	p, w, commit := fixture(t)
	selected, err := p.Select(l.ctx, w)
	l.check(err)
	if selected != commit {
		t.Fatal("source selection changed")
	}
	base := l.base(p, w, commit)
	l.prepare("first", base)
	l.prepare("sibling", base)
	first, unmountFirst := l.mounted("first")
	sibling, _ := l.mounted("sibling")
	fixtureGit(t, first, "checkout", "-b", "private-branch")
	l.check(os.WriteFile(filepath.Join(first, "file"), []byte("committed"), 0o600))
	fixtureGit(t, first, "add", "file")
	fixtureGit(t, first, "commit", "-m", "private commit")
	head := fixtureGit(t, first, "rev-parse", "HEAD")
	fixtureGit(t, first, "repack", "-ad")
	l.check(os.WriteFile(filepath.Join(first, "file"), []byte("staged"), 0o600))
	fixtureGit(t, first, "add", "file")
	l.check(os.WriteFile(filepath.Join(first, "file"), []byte("dirty"), 0o600))
	l.check(os.WriteFile(filepath.Join(first, "untracked"), []byte("retained"), 0o600))
	l.check(syncTree(first))
	unmountFirst()

	// reconnect without fetching or invoking the materializer.
	first, _ = l.mounted("first")
	assertCOWFile(t, first, "file", "dirty")
	assertCOWFile(t, first, "untracked", "retained")
	if fixtureGit(t, first, "rev-parse", "HEAD") != head ||
		fixtureGit(t, first, "symbolic-ref", "--short", "HEAD") != "private-branch" ||
		fixtureGit(t, first, "show", ":file") != "staged" {
		t.Fatal("resume changed branch, HEAD or index")
	}
	assertCOWFile(t, sibling, "file", "original")
	if fixtureGit(t, sibling, "rev-parse", "HEAD") != commit {
		t.Fatal("sibling history changed")
	}
	if _, err := os.Stat(filepath.Join(sibling, "untracked")); !os.IsNotExist(err) {
		t.Fatalf("sibling saw private file: %v", err)
	}
	l.check(independentAdmin(filepath.Join(first, ".git")))
	l.check(independentAdmin(filepath.Join(sibling, ".git")))
	_, err = l.snaps.View(l.ctx, "base-view", base)
	l.check(err)
	view, _ := l.mounted("base-view")
	assertCOWFile(t, view, "file", "original")
	if err := os.WriteFile(filepath.Join(view, "file"), []byte("forbidden"), 0o600); err == nil {
		t.Fatal("committed base view allowed a write")
	}
}

func assertCOWFile(t *testing.T, dir, name, want string) {
	t.Helper()
	data, err := os.ReadFile(filepath.Join(dir, name))
	if err != nil || string(data) != want {
		t.Fatalf("%s: %q, %v; want %q", name, data, err, want)
	}
}

func TestCOWLeaseHandoffAndDeletion(t *testing.T) {
	l := newCOWLab(t)
	l.prepare("staging", "")
	path, unmount := l.mounted("staging")
	l.check(os.WriteFile(filepath.Join(path, "file"), []byte("base"), 0o600))
	l.check(syncTree(path))
	unmount()
	l.check(l.snaps.Commit(l.ctx, "base", "staging"))
	cache := l.newLease("cache")
	l.protect(cache, "base")
	l.dropLease(l.lease)
	l.stat("base", snapshots.KindCommitted, "")

	workspace := l.newLease("workspace")
	l.ctx = leases.WithLease(l.ctx, workspace.ID)
	l.prepare("workspace", "base")
	l.dropLease(cache)
	l.stat("base", snapshots.KindCommitted, "")
	l.stat("workspace", snapshots.KindActive, "base")
	if err := l.snaps.Remove(l.ctx, "base"); !errdefs.IsFailedPrecondition(err) {
		t.Fatalf("parent removal with a live child: %v", err)
	}
	// a lease prevents GC, not an authorized explicit snapshot removal.
	l.check(l.snaps.Remove(l.ctx, "workspace"))
	if _, err := l.snaps.Stat(l.ctx, "workspace"); !errdefs.IsNotFound(err) {
		t.Fatalf("removed workspace still exists: %v", err)
	}
	l.dropLease(workspace)
	if _, err := l.snaps.Stat(l.ctx, "base"); !errdefs.IsNotFound(err) {
		t.Fatalf("unowned base survived synchronous GC: %v", err)
	}
}

type cowSample struct {
	Phase     string `json:"phase"`
	Sample    int    `json:"sample"`
	ElapsedNS int64  `json:"elapsed_ns"`
}

func measureCOW(t *testing.T, phase string, sample int, f func()) {
	t.Helper()
	start := time.Now()
	f()
	data, err := json.Marshal(
		cowSample{Phase: phase, Sample: sample, ElapsedNS: time.Since(start).Nanoseconds()},
	)
	if err != nil {
		t.Fatal(err)
	}
	fmt.Printf("COW_SAMPLE %s\n", data)
}
