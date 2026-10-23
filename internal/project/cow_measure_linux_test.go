//go:build linux && cowexperiment

package project

import (
	"fmt"
	"os"
	"path/filepath"
	"strconv"
	"testing"

	"github.com/containerd/containerd/v2/core/snapshots"

	"github.com/cirocosta/ev/internal/event"
)

// TestCOWMeasurements compares durable publication, not Go ns/op. Each sample
// retains its workspace until the phase ends, so retained volume counts grow.
func TestCOWMeasurements(t *testing.T) {
	for _, entries := range []int{100, 10000} {
		t.Run(strconv.Itoa(entries), func(t *testing.T) { measureCOWWorkload(t, entries) })
	}
}

func measureCOWWorkload(t *testing.T, entries int) {
	l := newCOWLab(t)
	p, w, _ := fixture(t)
	for i := range entries {
		path := filepath.Join(w.Endpoint, fmt.Sprintf("entry-%05d", i))
		l.check(os.WriteFile(path, []byte(fmt.Sprintf("entry %d\n", i)), 0o600))
	}
	fixtureGit(t, w.Endpoint, "add", ".")
	fixtureGit(t, w.Endpoint, "commit", "-m", "measurement tree")
	commit := ""
	measureCOW(t, strconv.Itoa(entries)+"/source_acquisition", 0, func() {
		var err error
		commit, err = p.Select(l.ctx, w)
		l.check(err)
	})
	base := ""
	measureCOW(t, strconv.Itoa(entries)+"/base_prepare_sync_commit", 0, func() {
		base = l.base(p, w, commit)
	})
	for i := range cowSampleCount(t) {
		measureCOWCreation(l, p, w, commit, base, entries, i)
	}
}

func cowSampleCount(t *testing.T) int {
	t.Helper()
	value := os.Getenv("EV_COW_SAMPLES")
	if value == "" {
		return 30
	}
	n, err := strconv.Atoi(value)
	if err != nil || n < 1 || n > 1000 {
		t.Fatal("EV_COW_SAMPLES must be between 1 and 1000")
	}
	return n
}

func measureCOWCreation(
	l *cowLab,
	p *Provisioner,
	w *event.WorkspaceIntent,
	commit, base string,
	entries, sample int,
) {
	l.t.Helper()
	id := fmt.Sprintf("%032x", sample+1)
	request := *w
	request.ID = id
	request.Path, _ = p.Path(id)
	request.Branch = "ev/task/" + id
	prefix := strconv.Itoa(entries) + "/"
	measureCOW(l.t, prefix+"directory_create", sample, func() {
		l.check(p.Checkout(l.ctx, &request, commit, RecipeKey(&request, commit)))
	})
	measureCOW(l.t, prefix+"cow_create", sample, func() {
		l.prepare(id, base)
		path, unmount := l.mounted(id)
		// an inherited index is private via COW. Warm creation changes only
		// the task branch and owner record, not checkout or tree-wide sync.
		l.check(configureWorkspace(l.ctx, path, &request, commit))
		l.check(writeOwner(ownerPath(path), owner{
			Kind: "workspace", ID: id, Request: request.RequestHash,
			Endpoint: request.Endpoint, Commit: commit, Recipe: RecipeKey(&request, commit),
		}))
		l.check(syncCOWMetadata(path, id))
		unmount()
	})
	measureCOW(l.t, prefix+"cow_resume", sample, func() {
		l.stat(id, snapshots.KindActive, base)
		path, unmount := l.mounted(id)
		assertCOWFile(l.t, path, "file", "original")
		unmount()
	})
	// exclude parity checks from the timing; they validate equal refs, HEAD,
	// index and owner binding, not an extra traversal charged to either path.
	path, unmount := l.mounted(id)
	for _, args := range [][]string{{"show-ref"}, {"symbolic-ref", "HEAD"}, {"ls-files", "--stage"}} {
		if got, want := fixtureGit(
			l.t,
			path,
			args...), fixtureGit(
			l.t,
			request.Path,
			args...); got != want {
			l.t.Fatalf("Git %v differs between COW and directory workspace", args)
		}
	}
	o, err := readOwner(ownerPath(path))
	l.check(err)
	if o.ID != request.ID {
		l.t.Fatal("COW binding differs from the request")
	}
	unmount()
}

func syncCOWMetadata(path, id string) error {
	// sync only paths this experiment writes. This is deliberately not a
	// general runtime publication barrier for concurrent mutable workspaces.
	for _, name := range []string{
		"config", "HEAD", "ev-owner.json", "refs/heads/ev/task/" + id,
		"refs/remotes/origin/main", "logs/HEAD", "logs/refs/heads/ev/task/" + id,
		"refs/heads/ev/task", "refs/heads/ev", "refs/heads", "refs/remotes/origin",
		"refs/remotes", "refs", "logs/refs/heads/ev/task", "logs/refs/heads/ev",
		"logs/refs/heads", "logs/refs", "logs", "",
	} {
		if err := syncPath(filepath.Join(path, ".git", name)); err != nil {
			return err
		}
	}
	return syncPath(path)
}
