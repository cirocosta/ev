//go:build linux && cowexperiment

package project

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/containerd/containerd/v2/core/leases"
	"github.com/containerd/containerd/v2/core/mount"
	"github.com/containerd/containerd/v2/core/snapshots"

	"github.com/cirocosta/ev/internal/event"
)

// TestCOWParallelRetention measures a bounded four-worker lane. It deliberately
// keeps all children, then compares retained unmounted storage with live mounts.
func TestCOWParallelRetention(t *testing.T) {
	testCOWParallelRetention(t, 0, "parallel4/")
}

func TestCOWHighEntryParallelRetention(t *testing.T) {
	testCOWParallelRetention(t, 10000, "parallel4/10000/")
}

func testCOWParallelRetention(t *testing.T, entries int, prefix string) {
	l := newCOWLab(t)
	p, w, _ := fixture(t)
	if entries > 0 {
		for i := range entries {
			l.check(
				os.WriteFile(
					filepath.Join(w.Endpoint, fmt.Sprintf("entry-%05d", i)),
					[]byte("retained source\n"),
					0o600,
				),
			)
		}
		fixtureGit(t, w.Endpoint, "add", ".")
		fixtureGit(t, w.Endpoint, "commit", "-m", "high-entry parallel source")
	}
	commit, err := p.Select(l.ctx, w)
	l.check(err)
	base := l.base(p, w, commit)
	stopCollector := cowConcurrentCollector(l)
	defer stopCollector()
	const width, batches = 4, 5
	paths := make([]string, width*batches)
	requests := make([]event.WorkspaceIntent, len(paths))
	for i := range paths {
		paths[i] = cowOwnedMountpoint(l)
		requests[i] = *w
		requests[i].ID = fmt.Sprintf("%032x", i+1)
		requests[i].Path, err = p.Path(requests[i].ID)
		l.check(err)
		requests[i].Branch = "ev/task/" + requests[i].ID
	}
	for batch := range batches {
		offset := batch * width
		measureCOWParallel(l, prefix+"directory_create", batch, width, func(i int) error {
			r := &requests[offset+i]
			return p.Checkout(l.ctx, r, commit, RecipeKey(r, commit))
		})
		measureCOWParallel(l, prefix+"cow_create", batch, width, func(i int) error {
			return cowCreateChild(
				l.ctx,
				l.snaps,
				base,
				paths[offset+i],
				&requests[offset+i],
				commit,
			)
		})
		measureCOWParallel(l, prefix+"cow_resume", batch, width, func(i int) error {
			return cowResumeChild(l.ctx, l.snaps, requests[offset+i].ID, paths[offset+i])
		})
	}
	cowStorageObservation(l, "retained_unmounted", requests)
	for i, r := range requests {
		mounts, err := l.snaps.Mounts(l.ctx, r.ID)
		l.check(err)
		l.check(mount.All(mounts, paths[i]))
	}
	cowStorageObservation(l, "retained_mounted", requests)
	for i := range paths {
		l.check(mount.UnmountAll(paths[i], 0))
	}
	for i, r := range requests {
		measureCOW(
			t,
			prefix+"logical_snapshot_remove",
			i,
			func() { l.check(l.snaps.Remove(l.ctx, r.ID)) },
		)
		assertCOWMissing(l.ctx, t, l.snaps, r.ID)
	}
	cowStorageObservation(l, "children_logically_removed", nil)
}

func cowOwnedMountpoint(l *cowLab) string {
	l.t.Helper()
	path, err := os.MkdirTemp("", "ev-cow-parallel-")
	l.check(err)
	l.t.Cleanup(func() {
		if err := mount.UnmountAll(path, 0); err != nil {
			l.cleanupFailed = true
			l.t.Error(err)
			return
		}
		if err := os.Remove(path); err != nil {
			l.t.Error(err)
		}
	})
	return path
}

func cowCreateChild(
	ctx context.Context,
	snaps snapshots.Snapshotter,
	base, path string,
	r *event.WorkspaceIntent,
	commit string,
) (err error) {
	mounts, err := snaps.Prepare(ctx, r.ID, base)
	if err != nil {
		return err
	}
	// even a partially successful mount must be undone before releasing backing.
	defer func() { err = errors.Join(err, mount.UnmountAll(path, 0)) }()
	if err = mount.All(mounts, path); err != nil {
		return err
	}
	if err = configureWorkspace(ctx, path, r, commit); err != nil {
		return err
	}
	if err = writeOwner(
		ownerPath(path),
		owner{
			Kind:     "workspace",
			ID:       r.ID,
			Request:  r.RequestHash,
			Endpoint: r.Endpoint,
			Commit:   commit,
			Recipe:   RecipeKey(r, commit),
		},
	); err != nil {
		return err
	}
	return syncCOWMetadata(path, r.ID)
}

func cowResumeChild(
	ctx context.Context,
	snaps snapshots.Snapshotter,
	key, path string,
) (err error) {
	mounts, err := snaps.Mounts(ctx, key)
	if err != nil {
		return err
	}
	defer func() { err = errors.Join(err, mount.UnmountAll(path, 0)) }()
	if err = mount.All(mounts, path); err != nil {
		return err
	}
	data, err := os.ReadFile(filepath.Join(path, "file"))
	if err != nil {
		return err
	}
	if string(data) != "original" {
		return errors.New("parallel resume changed retained data")
	}
	return nil
}

type cowParallelResult struct {
	elapsed time.Duration
	err     error
}

func measureCOWParallel(l *cowLab, phase string, batch, width int, work func(int) error) {
	l.t.Helper()
	ready := make(chan struct{})
	results := make(chan cowParallelResult, width)
	for i := range width {
		go func() {
			<-ready
			start := time.Now()
			err := work(i)
			results <- cowParallelResult{time.Since(start), err}
		}()
	}
	start := time.Now()
	close(ready)
	var failures error
	collected := make([]cowParallelResult, 0, width)
	for range width {
		result := <-results
		failures = errors.Join(failures, result.err)
		collected = append(collected, result)
	}
	elapsed := time.Since(start)
	for i, result := range collected {
		cowPrintJSON(
			l.t,
			"COW_SAMPLE",
			cowSample{
				Phase:     phase,
				Sample:    batch*width + i,
				ElapsedNS: result.elapsed.Nanoseconds(),
			},
		)
	}
	cowPrintJSON(
		l.t,
		"COW_SAMPLE",
		cowSample{Phase: phase + "/batch", Sample: batch, ElapsedNS: elapsed.Nanoseconds()},
	)
	l.check(failures)
}

func cowStorageObservation(l *cowLab, phase string, requests []event.WorkspaceIntent) {
	l.t.Helper()
	var bytes, inodes int64
	for _, r := range requests {
		usage, err := l.snaps.Usage(l.ctx, r.ID)
		l.check(err)
		bytes += usage.Size
		inodes += usage.Inodes
	}
	cowPrintJSON(
		l.t,
		"COW_STORAGE",
		map[string]any{
			"phase":                    phase,
			"children":                 len(requests),
			"snapshotter_usage_bytes":  bytes,
			"snapshotter_usage_inodes": inodes,
		},
	)
	// filesystem observations include the baseline, base, daemon and other files;
	// they are not exclusive per-volume or immediate physical reclaim measures.
	l.verifyFilesystems()
}

func cowPrintJSON(t *testing.T, prefix string, value any) {
	t.Helper()
	data, err := json.Marshal(value)
	if err != nil {
		t.Fatal(err)
	}
	fmt.Printf("%s %s\n", prefix, data)
}

// the collector exercises containerd GC while children are being prepared and
// retained. It is not ev ownership collection and touches only this namespace.
func cowConcurrentCollector(l *cowLab) func() {
	ctx, cancel := context.WithCancel(l.ctx)
	type result struct {
		cycles int
		err    error
	}
	completed := make(chan result, 1)
	go func() {
		cycles := 0
		for {
			if ctx.Err() != nil {
				completed <- result{cycles, nil}
				return
			}
			lease, err := l.client.LeasesService().
				Create(ctx, leases.WithID(fmt.Sprintf("collector-%d", cycles)))
			if err == nil {
				err = l.client.LeasesService().Delete(ctx, lease, leases.SynchronousDelete)
			}
			if err != nil {
				if ctx.Err() != nil {
					err = nil
				}
				completed <- result{cycles, err}
				return
			}
			cycles++
			select {
			case <-ctx.Done():
			case <-time.After(10 * time.Millisecond):
			}
		}
	}()
	return func() {
		cancel()
		r := <-completed
		if r.err != nil {
			l.t.Error(r.err)
		}
		cowPrintJSON(l.t, "COW_COLLECTOR", map[string]any{"synchronous_gc_cycles": r.cycles})
	}
}
