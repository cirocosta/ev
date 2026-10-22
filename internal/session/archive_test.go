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
	a, err := m.beginArchive(context.Background(), request.ID, s)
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
