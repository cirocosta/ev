package session

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"sync"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/project"
)

func TestDeleteArchivedHistory(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	id := s.Info().ID
	if err := h.manager.Delete(
		context.Background(),
		id,
		false,
		false,
	); !errors.Is(
		err,
		ErrInvalid,
	) {
		t.Fatalf("live deletion: %v", err)
	}
	if err := s.Close(""); err != nil {
		t.Fatal(err)
	}
	dir := h.manager.blobDir(id)
	if err := os.MkdirAll(dir, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "attachment"), []byte("data"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := h.manager.Delete(context.Background(), id, false, false); err != nil {
		t.Fatal(err)
	}
	for _, path := range []string{dir, h.manager.path(id)} {
		if _, err := os.Stat(path); !os.IsNotExist(err) {
			t.Fatalf("still present %s: %v", path, err)
		}
	}
	if _, err := h.manager.Get(id); !errors.Is(err, ErrNotFound) {
		t.Fatalf("get deleted: %v", err)
	}
	if _, err := s.PutBlob(nil); !errors.Is(err, ErrClosed) {
		t.Fatalf("stale upload: %v", err)
	}
	if err := s.SetMeta("", event.MetaChange{Title: new("changed")}); !errors.Is(err, ErrClosed) {
		t.Fatalf("stale metadata: %v", err)
	}
	if err := h.manager.Delete(context.Background(), id, false, false); err != nil {
		t.Fatalf("retry: %v", err)
	}
}

func TestDeleteRetainedChild(t *testing.T) {
	h := newHarness(t)
	parent := h.create(event.FullAccess)
	child := h.createChild(event.FullAccess, &event.Parent{Session: parent.Info().ID, Call: "call"})
	if err := parent.Close(""); err != nil {
		t.Fatal(err)
	}
	if err := h.manager.Delete(
		context.Background(),
		parent.Info().ID,
		false,
		true,
	); !errors.Is(
		err,
		ErrInvalid,
	) {
		t.Fatalf("retained child: %v", err)
	}
	if err := child.Close(""); err != nil {
		t.Fatal(err)
	}
	if err := h.manager.Delete(context.Background(), child.Info().ID, false, false); err != nil {
		t.Fatal(err)
	}
	if err := h.manager.Delete(context.Background(), parent.Info().ID, false, false); err != nil {
		t.Fatal(err)
	}
}

func TestDeleteRetryAfterRestart(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	id := s.Info().ID
	if err := s.Close(""); err != nil {
		t.Fatal(err)
	}
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	p, err := recoverPending(h.manager.path(id))
	if err != nil {
		t.Fatal(err)
	}
	if err := p.append(
		event.Event{Type: event.TypeDelete, Delete: &event.DeleteIntent{}},
	); err != nil {
		t.Fatal(err)
	}
	if err := p.close(); err != nil {
		t.Fatal(err)
	}
	m, err := NewManager(*h.manager.deps)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Shutdown() }()
	if _, err := m.Get(id); !errors.Is(err, ErrClosed) {
		t.Fatalf("load deletion intent: %v", err)
	}
	if err := m.Delete(context.Background(), id, true, false); err != nil {
		t.Fatalf("legacy choice: %v", err)
	}
	if err := m.Delete(context.Background(), id, false, false); err != nil {
		t.Fatal(err)
	}
}

func TestDeleteDependencyBindings(t *testing.T) {
	owner := event.NewID()
	w := &event.WorkspaceIntent{Path: "/managed/owner"}
	for _, other := range []event.Session{
		{Discovery: &event.DiscoveryContext{Owner: owner}},
		{Cwd: "/managed/owner/subdir"},
	} {
		if !dependsOn(other, owner, w) {
			t.Fatalf("missed dependency: %+v", other)
		}
	}
	if dependsOn(event.Session{Cwd: "/managed/owner-other"}, owner, w) {
		t.Fatal("sibling is not shared")
	}
}

func TestDeleteManagedDirtyRestartAndDiscovery(t *testing.T) {
	for _, keep := range []bool{false, true} {
		t.Run(map[bool]string{false: "force", true: "keep"}[keep], func(t *testing.T) {
			m, deps, request, _ := managedManager(t)
			s, err := m.CreateProject(context.Background(), request, nil)
			if err != nil {
				t.Fatal(err)
			}
			cwd := s.Info().Cwd
			dependent, err := m.Create(event.NewID(), cwd, nil, event.Settings{}, nil)
			if err != nil {
				t.Fatal(err)
			}
			if err := s.Close(""); err != nil {
				t.Fatal(err)
			}
			for _, workspace := range []bool{false, true} {
				if err := m.Delete(
					context.Background(),
					request.ID,
					workspace,
					true,
				); !errors.Is(
					err,
					ErrInvalid,
				) {
					t.Fatalf("discovery owner deletion workspace=%v: %v", workspace, err)
				}
			}
			if err := dependent.Close(""); err != nil {
				t.Fatal(err)
			}
			if err := m.Delete(
				context.Background(),
				dependent.Info().ID,
				false,
				false,
			); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(
				filepath.Join(cwd, "local-data"),
				[]byte("keep"),
				0o600,
			); err != nil {
				t.Fatal(err)
			}
			if err := m.Archive(
				context.Background(),
				request.ID,
				"", false, false,
			); !errors.Is(
				err,
				project.ErrWorkspaceDirty,
			) {
				t.Fatalf("dirty deletion: %v", err)
			}
			if _, err := os.Stat(m.path(request.ID)); err != nil {
				t.Fatal(err)
			}
			if _, err := m.Get(request.ID); err != nil {
				t.Fatalf("dirty refusal made history unreadable: %v", err)
			}
			if err := m.Shutdown(); err != nil {
				t.Fatal(err)
			}
			journal, err := recoverPending(m.path(request.ID))
			if err != nil {
				t.Fatal(err)
			}
			if journal.state.Delete != nil {
				t.Fatal("dirty refusal persisted deletion intent")
			}
			if journal.state.Archive == nil || journal.state.Archive.Complete {
				t.Fatal("dirty archive lost pending cleanup intent")
			}
			if err := journal.close(); err != nil {
				t.Fatal(err)
			}
			restarted, err := NewManager(deps)
			if err != nil {
				t.Fatal(err)
			}
			defer func() { _ = restarted.Shutdown() }()
			if _, err := restarted.Get(request.ID); err != nil {
				t.Fatalf("load archived history: %v", err)
			}
			if err := restarted.Archive(
				context.Background(),
				request.ID,
				"",
				keep,
				true,
			); err != nil {
				t.Fatal(err)
			}
			if err := restarted.Delete(context.Background(), request.ID, true, true); err != nil {
				t.Fatal(err)
			}
			if keep {
				data, err := os.ReadFile(filepath.Join(cwd, "local-data"))
				if err != nil || string(data) != "keep" {
					t.Fatalf("workspace changed: %q, %v", data, err)
				}
			} else if _, err := os.Stat(cwd); !os.IsNotExist(err) {
				t.Fatalf("workspace retained: %v", err)
			}
			if _, err := restarted.Get(request.ID); !errors.Is(err, ErrNotFound) {
				t.Fatalf("history retained: %v", err)
			}
		})
	}
}

func TestDeleteConcurrentAccess(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	id := s.Info().ID
	if err := s.Close(""); err != nil {
		t.Fatal(err)
	}
	var wg sync.WaitGroup
	for range 8 {
		wg.Go(func() {
			for range 10 {
				_, err := h.manager.Get(id)
				if err != nil && !errors.Is(err, ErrNotFound) {
					t.Errorf("concurrent get: %v", err)
				}
			}
		})
		wg.Go(func() {
			if err := h.manager.Delete(context.Background(), id, false, false); err != nil {
				t.Errorf("concurrent delete: %v", err)
			}
		})
	}
	wg.Wait()
	if _, err := os.Stat(h.manager.path(id)); !os.IsNotExist(err) {
		t.Fatalf("journal: %v", err)
	}
}

func TestDeleteRetriesRetirementCloseFailure(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	id := s.Info().ID
	if err := s.Close(""); err != nil {
		t.Fatal(err)
	}
	if err := s.journal.file.Close(); err != nil {
		t.Fatal(err)
	}
	if err := h.manager.Delete(context.Background(), id, false, false); err == nil {
		t.Fatal("expected retirement close failure")
	}
	if err := h.manager.Delete(context.Background(), id, false, false); err != nil {
		t.Fatalf("retry after retirement close failure: %v", err)
	}
}

func TestDeleteChildOfLiveParent(t *testing.T) {
	h := newHarness(t)
	parent := h.create(event.FullAccess)
	child := h.createChild(event.FullAccess, &event.Parent{Session: parent.Info().ID, Call: "call"})
	if err := child.Close(""); err != nil {
		t.Fatal(err)
	}
	id := child.Info().ID
	sub, err := child.Subscribe(0, "")
	if err != nil {
		t.Fatal(err)
	}
	err = h.manager.Delete(context.Background(), id, false, false)
	if !errors.Is(err, ErrInvalid) {
		t.Fatalf("child of a live parent: %v", err)
	}
	// a refused deletion leaves the session loaded and its streams open.
	for open := true; open; {
		select {
		case _, ok := <-sub.C:
			if !ok {
				t.Fatal("refused deletion closed the stream")
			}
		default:
			open = false
		}
	}
	if got, err := h.manager.Get(id); err != nil || got != child {
		t.Fatalf("refused deletion unloaded the session: %v", err)
	}
	sub.Close()
	if err := parent.Close(""); err != nil {
		t.Fatal(err)
	}
	if err := h.manager.Delete(context.Background(), id, false, false); err != nil {
		t.Fatal(err)
	}
}

func TestDeletionWaitsOnlyForItsSession(t *testing.T) {
	h := newHarness(t)
	other := h.create(event.FullAccess)
	gone, workspace := event.NewID(), t.TempDir()
	d := &deletion{done: make(chan struct{}), workspace: workspace}
	h.manager.mu.Lock()
	h.manager.deleting[gone] = d
	h.manager.mu.Unlock()
	if _, err := h.manager.Get(other.Info().ID); err != nil {
		t.Fatalf("another session waited: %v", err)
	}
	inside := filepath.Join(workspace, "sub")
	if err := os.Mkdir(inside, 0o700); err != nil {
		t.Fatal(err)
	}
	if _, err := h.manager.Create(
		event.NewID(), inside, nil, event.Settings{}, nil,
	); !errors.Is(err, ErrInvalid) {
		t.Fatalf("session started in a workspace being removed: %v", err)
	}
	got := make(chan error, 1)
	go func() {
		_, err := h.manager.Get(gone)
		got <- err
	}()
	select {
	case err := <-got:
		t.Fatalf("get did not wait for the deletion: %v", err)
	case <-time.After(50 * time.Millisecond):
	}
	h.manager.endDelete(gone, d)
	if err := <-got; !errors.Is(err, ErrNotFound) {
		t.Fatalf("get after deletion: %v", err)
	}
}
