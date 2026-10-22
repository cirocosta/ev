package session

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/project"
)

func TestArchiveUnauthorizedDirtyRetry(t *testing.T) {
	m, _, request, _ := managedManager(t)
	s, err := m.CreateProject(context.Background(), request, nil)
	if err != nil {
		t.Fatal(err)
	}
	s.Claim("owner")
	path := filepath.Join(s.Info().Cwd, "private")
	if err := os.WriteFile(path, []byte("data"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := m.Archive(
		context.Background(),
		request.ID,
		"owner",
		false,
		false,
	); !errors.Is(
		err,
		project.ErrWorkspaceDirty,
	) {
		t.Fatalf("dirty: %v", err)
	}
	if err := m.Archive(
		context.Background(),
		request.ID,
		"intruder",
		false,
		true,
	); !errors.Is(
		err,
		ErrNotController,
	) {
		t.Fatalf("unauthorized force: %v", err)
	}
	if _, err := os.Stat(path); err != nil {
		t.Fatal(err)
	}
}

func TestArchiveCompletedChoiceConflict(t *testing.T) {
	for _, keep := range []bool{true, false} {
		t.Run(map[bool]string{true: "kept", false: "removed"}[keep], func(t *testing.T) {
			m, _, request, _ := managedManager(t)
			if _, err := m.CreateProject(context.Background(), request, nil); err != nil {
				t.Fatal(err)
			}
			if err := m.Archive(context.Background(), request.ID, "", keep, false); err != nil {
				t.Fatal(err)
			}
			if err := m.Archive(
				context.Background(),
				request.ID,
				"",
				!keep,
				true,
			); !errors.Is(
				err,
				ErrInvalid,
			) {
				t.Fatalf("conflicting completed choice: %v", err)
			}
		})
	}
}

func TestArchiveRemovalReceiptRestart(t *testing.T) {
	m, deps, request, _ := managedManager(t)
	s, err := m.CreateProject(context.Background(), request, nil)
	if err != nil {
		t.Fatal(err)
	}
	if err := s.Close(""); err != nil {
		t.Fatal(err)
	}
	if err := s.recordArchive(false, false); err != nil {
		t.Fatal(err)
	}
	info := s.Info()
	// remove outside archive to model a crash after removal but before completion.
	if err := deps.Projects.Remove(
		context.Background(),
		info.Workspace,
		info.Provisioning.RecipeKey,
		false,
	); err != nil {
		t.Fatal(err)
	}
	if err := m.Shutdown(); err != nil {
		t.Fatal(err)
	}
	restarted, err := NewManager(deps)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = restarted.Shutdown() }()
	if err := restarted.Archive(
		context.Background(),
		request.ID,
		"",
		true,
		false,
	); !errors.Is(
		err,
		ErrInvalid,
	) {
		t.Fatalf("keep after removal receipt: %v", err)
	}
	if err := restarted.Archive(context.Background(), request.ID, "", false, false); err != nil {
		t.Fatal(err)
	}
}

func TestArchiveUnloadedListing(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	id := s.Info().ID
	if err := h.manager.Archive(context.Background(), id, "", true, false); err != nil {
		t.Fatal(err)
	}
	assert := func(info Info) {
		t.Helper()
		data, err := json.Marshal(info)
		if err != nil {
			t.Fatal(err)
		}
		var got struct {
			Archive *event.Archive `json:"archive"`
		}
		if err := json.Unmarshal(data, &got); err != nil {
			t.Fatal(err)
		}
		if info.Status != StatusClosed || got.Archive == nil || !got.Archive.Complete ||
			!got.Archive.KeepWorkspace {
			t.Fatalf("listing: %s", data)
		}
	}
	assert(s.Info())
	loaded := s.Info()
	loaded.Archive.Complete = false
	assert(s.Info())
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	restarted, err := NewManager(*h.manager.deps)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = restarted.Shutdown() }()
	infos, err := restarted.List()
	if err != nil {
		t.Fatal(err)
	}
	if len(infos) != 1 {
		t.Fatalf("list: %v", infos)
	}
	assert(infos[0])
	infos[0].Archive.Complete = false
	again, err := restarted.List()
	if err != nil {
		t.Fatal(err)
	}
	assert(again[0])
}

type archiveSyncFile struct {
	journalFile
	syncs      int
	beforeSync func() error
}

func (f *archiveSyncFile) Sync() error {
	f.syncs++
	if f.beforeSync != nil {
		if err := f.beforeSync(); err != nil {
			return err
		}
	}
	return f.journalFile.Sync()
}

func TestArchiveDurableHeadroom(t *testing.T) {
	for _, full := range []bool{false, true} {
		t.Run(map[bool]string{false: "sync", true: "full"}[full], func(t *testing.T) {
			h := newHarness(t)
			s := h.create(event.FullAccess)
			if err := s.Close(""); err != nil {
				t.Fatal(err)
			}
			spy := &archiveSyncFile{journalFile: s.journal.file}
			s.journal.file = spy
			if full {
				s.journal.size = maxLogBytes
			}
			for _, complete := range []bool{false, true} {
				before := spy.syncs
				if err := s.recordArchive(false, complete); err != nil {
					t.Fatal(err)
				}
				if spy.syncs != before+1 {
					t.Fatalf("archive complete=%v did not sync", complete)
				}
			}
		})
	}
}

func TestArchiveWaitsForConcurrentClose(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	s.turns.Add(1)
	closed := make(chan error, 1)
	go func() { closed <- s.Close("") }()
	deadline := time.Now().Add(time.Second)
	for {
		s.mu.Lock()
		closing := s.closing
		s.mu.Unlock()
		if closing {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("close did not start")
		}
		time.Sleep(time.Millisecond)
	}
	archived := make(chan error, 1)
	go func() { archived <- h.manager.Archive(context.Background(), s.Info().ID, "", true, false) }()
	select {
	case err := <-archived:
		s.turns.Done()
		closeErr := <-closed
		t.Fatalf("archive returned before close: %v (close: %v)", err, closeErr)
	case <-time.After(20 * time.Millisecond):
	}
	s.turns.Done()
	if err := <-closed; err != nil {
		t.Fatal(err)
	}
	if err := <-archived; err != nil {
		t.Fatal(err)
	}
	count := 0
	for _, e := range s.events {
		if e.Type == event.TypeClose {
			count++
		}
	}
	if count != 1 {
		t.Fatalf("close events: %d", count)
	}
}

func TestArchiveSyncBeforeRemovalAndReturn(t *testing.T) {
	m, _, request, _ := managedManager(t)
	s, err := m.CreateProject(context.Background(), request, nil)
	if err != nil {
		t.Fatal(err)
	}
	cwd := s.Info().Cwd
	spy := &archiveSyncFile{journalFile: s.journal.file}
	intentSynced, completionSynced := false, false
	spy.beforeSync = func() error {
		e := s.events[len(s.events)-1]
		if e.Archive == nil {
			return nil
		}
		_, err := os.Stat(cwd)
		if e.Archive.Complete {
			if !intentSynced || !os.IsNotExist(err) {
				t.Errorf("completion before intent/removal: %v", err)
			}
			completionSynced = true
		} else {
			if err != nil {
				t.Errorf("intent after removal: %v", err)
			}
			intentSynced = true
		}
		return nil
	}
	s.journal.file = spy
	if err := m.Archive(context.Background(), request.ID, "", false, false); err != nil {
		t.Fatal(err)
	}
	if !intentSynced || !completionSynced {
		t.Fatal("archive acknowledged before both syncs")
	}
	spy.beforeSync = nil
}

func TestArchivePendingUnloadedDependent(t *testing.T) {
	m, deps, request, _ := managedManager(t)
	owner, err := m.CreateProject(context.Background(), request, nil)
	if err != nil {
		t.Fatal(err)
	}
	dependent, err := m.Create(event.NewID(), owner.Info().Cwd, nil, event.Settings{}, nil)
	if err != nil {
		t.Fatal(err)
	}
	if err := m.Archive(
		context.Background(),
		request.ID,
		"",
		false,
		false,
	); !errors.Is(
		err,
		ErrInvalid,
	) {
		t.Fatalf("active dependent: %v", err)
	}
	if err := m.Archive(context.Background(), dependent.Info().ID, "", true, false); err != nil {
		t.Fatal(err)
	}
	if err := m.Shutdown(); err != nil {
		t.Fatal(err)
	}
	restarted, err := NewManager(deps)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = restarted.Shutdown() }()
	infos, err := restarted.List()
	if err != nil {
		t.Fatal(err)
	}
	for _, info := range infos {
		if info.Status != StatusClosed || info.Archive == nil {
			t.Fatalf("unloaded lifecycle: %+v", info)
		}
		if info.ID == request.ID && info.Archive.Complete {
			t.Fatal("pending cleanup lost")
		}
	}
	if err := restarted.Archive(context.Background(), request.ID, "", false, false); err != nil {
		t.Fatalf("unloaded closed dependent blocked cleanup: %v", err)
	}
}

type archiveFailureFile struct {
	journalFile
	failure error
	write   bool
}

func (f *archiveFailureFile) Write(p []byte) (int, error) {
	if f.write {
		return 0, f.failure
	}
	return f.journalFile.Write(p)
}

func (f *archiveFailureFile) Sync() error { return f.failure }

func TestArchiveCompletionFailureNeverAcknowledgedOnRetry(t *testing.T) {
	for _, write := range []bool{true, false} {
		t.Run(map[bool]string{true: "write", false: "sync"}[write], func(t *testing.T) {
			h := newHarness(t)
			s := h.create(event.FullAccess)
			if err := s.Close(""); err != nil {
				t.Fatal(err)
			}
			failure := errors.New("archive completion I/O failed")
			s.journal.file = &archiveFailureFile{
				journalFile: s.journal.file,
				failure:     failure,
				write:       write,
			}
			for attempt := range 2 {
				if err := h.manager.Archive(
					context.Background(),
					s.Info().ID,
					"",
					true,
					false,
				); !errors.Is(
					err,
					failure,
				) {
					t.Fatalf("attempt %d acknowledged undurable completion: %v", attempt+1, err)
				}
			}
			_ = h.manager.Shutdown()
			restarted, err := NewManager(*h.manager.deps)
			if err != nil {
				t.Fatal(err)
			}
			defer func() { _ = restarted.Shutdown() }()
			loaded, err := restarted.Get(s.Info().ID)
			if err != nil {
				t.Fatal(err)
			}
			if write && loaded.Info().Archive != nil {
				t.Fatal("failed write unexpectedly persisted keep completion")
			}
			if loaded.Info().Status != StatusClosed {
				t.Fatal("recovery lost closed history")
			}
		})
	}
}

// a close that recorded itself but failed to stop a process must not fail
// every later archive retry with that stale error.
func TestClosedSessionCloseIgnoresEarlierStopError(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	if err := s.Close(""); err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	s.closeErr = errors.New("stop failed")
	s.mu.Unlock()
	if err := s.Close(""); err != nil {
		t.Fatalf("close after recorded close: %v", err)
	}
}
