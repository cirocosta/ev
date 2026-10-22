package session

import (
	"context"
	"errors"
	"os"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

func TestDeleteLegacyFlagsNeverRemoveWorkspace(t *testing.T) {
	m, _, request, _ := managedManager(t)
	s, err := m.CreateProject(context.Background(), request, nil)
	if err != nil {
		t.Fatal(err)
	}
	if err := s.Close(""); err != nil {
		t.Fatal(err)
	}
	if err := m.Delete(context.Background(), request.ID, true, true); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(s.Info().Cwd); err != nil {
		t.Fatalf("history deletion removed workspace: %v", err)
	}
}

func TestArchiveRetainedDependentRestart(t *testing.T) {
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
		t.Fatalf("active dependency: %v", err)
	}
	if s.Info().Status != StatusClosed {
		t.Fatal("cleanup refusal did not archive history")
	}
	if err := m.Archive(context.Background(), dependent.Info().ID, "", true, false); err != nil {
		t.Fatal(err)
	}
	if err := m.Archive(context.Background(), request.ID, "", false, false); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(cwd); !os.IsNotExist(err) {
		t.Fatalf("workspace remains: %v", err)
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
		if info.Status != StatusClosed || info.Archive == nil || !info.Archive.Complete {
			t.Fatalf("unloaded archive: %+v", info)
		}
	}
	for _, id := range []string{request.ID, dependent.Info().ID} {
		loaded, err := restarted.Get(id)
		if err != nil {
			t.Fatalf("closed history %s: %v", id, err)
		}
		if loaded.Info().Status != StatusClosed {
			t.Fatal("history reopened")
		}
	}
	if err := restarted.Archive(context.Background(), request.ID, "", false, false); err != nil {
		t.Fatalf("retry: %v", err)
	}
}

func TestArchiveExcludesCreationAndForks(t *testing.T) {
	m, _, request, _ := managedManager(t)
	s, err := m.CreateProject(context.Background(), request, nil)
	if err != nil {
		t.Fatal(err)
	}
	a, err := m.beginArchive(context.Background(), request.ID, s, false)
	if err != nil {
		t.Fatal(err)
	}
	defer m.endArchive(request.ID, a)
	if _, err := m.Create(
		event.NewID(),
		s.Info().Cwd,
		nil,
		event.Settings{},
		nil,
	); !errors.Is(
		err,
		ErrInvalid,
	) {
		t.Fatalf("created dependent during cleanup: %v", err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Millisecond)
	defer cancel()
	if _, err := m.Fork(
		ctx,
		request.ID,
		event.NewID(),
		1,
	); !errors.Is(
		err,
		context.DeadlineExceeded,
	) {
		t.Fatalf("fork bypassed cleanup: %v", err)
	}
}

func TestArchiveKeepDecisionSurvivesRestart(t *testing.T) {
	m, deps, request, _ := managedManager(t)
	s, err := m.CreateProject(context.Background(), request, nil)
	if err != nil {
		t.Fatal(err)
	}
	if err := m.Archive(context.Background(), request.ID, "", true, false); err != nil {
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
		false,
		true,
	); !errors.Is(
		err,
		ErrInvalid,
	) {
		t.Fatal(err)
	}
	if _, err := os.Stat(s.Info().Cwd); err != nil {
		t.Fatalf("completed keep choice lost: %v", err)
	}
	if err := restarted.Delete(context.Background(), request.ID, true, true); err != nil {
		t.Fatal(err)
	}
	if _, err := os.Stat(s.Info().Cwd); err != nil {
		t.Fatalf("history deletion lost kept workspace: %v", err)
	}
}

func TestArchiveWithoutCleanupIgnoresUnrelatedWork(t *testing.T) {
	for _, tc := range []struct {
		name          string
		managed, keep bool
	}{
		{name: "external"},
		{name: "external keep", keep: true},
		{name: "managed keep", managed: true, keep: true},
		{name: "managed cleanup", managed: true},
	} {
		for _, work := range []string{"provision", "fork"} {
			t.Run(tc.name+"/"+work, func(t *testing.T) {
				m, _, request, _ := managedManager(t)
				var s *Session
				var err error
				if tc.managed {
					s, err = m.CreateProject(t.Context(), request, nil)
				} else {
					s, err = m.Create(event.NewID(), t.TempDir(), nil, event.Settings{}, nil)
				}
				if err != nil {
					t.Fatal(err)
				}
				other, done := event.NewID(), make(chan struct{})
				// a real provision or fork retains this reservation while disk/network work runs.
				m.mu.Lock()
				if work == "provision" {
					m.pending[other] = &projectAttempt{
						request: ProjectRequest{ID: other},
						done:    done,
						cancel:  func() {},
					}
				} else {
					m.forking[other] = &forkAttempt{done: done, cancel: func() {}}
				}
				m.mu.Unlock()
				defer func() {
					m.mu.Lock()
					delete(m.pending, other)
					delete(m.forking, other)
					close(done)
					m.mu.Unlock()
				}()
				ctx, cancel := context.WithTimeout(t.Context(), time.Second)
				defer cancel()
				err = m.Archive(ctx, s.Info().ID, "", tc.keep, false)
				if tc.managed && !tc.keep {
					if !errors.Is(err, context.DeadlineExceeded) ||
						s.Info().Status == StatusClosed {
						t.Fatalf("owned cleanup bypassed in-flight %s: %v", work, err)
					}
					return
				}
				if err != nil {
					t.Fatalf("unrelated %s blocked non-removing archive: %v", work, err)
				}
				info := s.Info()
				if info.Status != StatusClosed || info.Archive == nil || !info.Archive.Complete {
					t.Fatalf("archive incomplete: %+v", info)
				}
				if _, err := os.Stat(info.Cwd); err != nil {
					t.Fatalf("non-removing archive lost cwd: %v", err)
				}
			})
		}
	}
}

func TestNonRemovingArchiveAllowsUnrelatedFork(t *testing.T) {
	h := newHarness(t, say("prefix"))
	source := h.create(event.FullAccess)
	sub := subscribe(t, source)
	submit(t, source, "a", event.Queue, "record a message")
	await(t, sub, event.TypeTurnEnd)
	var seq uint64
	source.mu.Lock()
	for _, e := range source.events {
		if e.Type == event.TypeMessage {
			seq = e.Seq
		}
	}
	source.mu.Unlock()
	selected := h.create(event.FullAccess)
	a, err := h.manager.beginArchive(t.Context(), selected.Info().ID, selected, false)
	if err != nil {
		t.Fatal(err)
	}
	defer h.manager.endArchive(selected.Info().ID, a)
	ctx, cancel := context.WithTimeout(t.Context(), time.Second)
	defer cancel()
	if _, err := h.manager.Fork(ctx, source.Info().ID, event.NewID(), seq); err != nil {
		t.Fatalf("non-removing archive blocked unrelated fork: %v", err)
	}
	ctx, cancelSame := context.WithTimeout(t.Context(), 20*time.Millisecond)
	defer cancelSame()
	if _, err := h.manager.Fork(
		ctx,
		selected.Info().ID,
		event.NewID(),
		1,
	); !errors.Is(
		err,
		context.DeadlineExceeded,
	) {
		t.Fatalf("same-session fork bypassed archive: %v", err)
	}
}
