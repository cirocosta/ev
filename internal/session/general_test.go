package session

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func generalManager(t *testing.T) (*Manager, Deps) {
	t.Helper()
	deps := Deps{Dir: t.TempDir()}
	m, err := NewManager(deps)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = m.Shutdown() })
	return m, deps
}

func assertGeneral(t *testing.T, info Info) {
	t.Helper()
	data, err := json.Marshal(info)
	if err != nil {
		t.Fatal(err)
	}
	var raw map[string]any
	if err := json.Unmarshal(data, &raw); err != nil {
		t.Fatal(err)
	}
	if !info.General || raw["general"] != true || info.Workspace != nil || info.Discovery != nil {
		t.Fatalf("missing General marker or managed binding: %s", data)
	}
}

func TestGeneralConcurrentRetryRestartAndDelete(t *testing.T) {
	m, deps := generalManager(t)
	id := event.NewID()
	var wg sync.WaitGroup
	results := make(chan *Session, 8)
	for range 8 {
		wg.Go(func() {
			s, err := m.CreateGeneral(id, nil, event.Settings{})
			if err != nil {
				t.Error(err)
				return
			}
			results <- s
		})
	}
	wg.Wait()
	close(results)
	var first *Session
	for s := range results {
		if first == nil {
			first = s
		}
		if s != first {
			t.Fatal("duplicate runtime")
		}
	}
	if first == nil {
		t.Fatal("no session")
	}
	assertGeneral(t, first.Info())
	cwd := filepath.Join(deps.Dir, "general", id)
	if first.Info().Cwd != cwd {
		t.Fatalf("cwd: %s", first.Info().Cwd)
	}
	for _, path := range []string{filepath.Dir(cwd), cwd} {
		info, err := os.Stat(path)
		if err != nil {
			t.Fatal(err)
		}
		if info.Mode().Perm() != 0o700 {
			t.Fatalf("permissions: %s %v", path, info.Mode())
		}
	}
	keep := filepath.Join(cwd, "keep")
	if err := os.WriteFile(keep, []byte("persist"), 0o600); err != nil {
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
	for range 2 {
		infos, err := restarted.List()
		if err != nil || len(infos) != 1 {
			t.Fatalf("list: %v %v", infos, err)
		}
		assertGeneral(t, infos[0])
	}
	resumed, err := restarted.CreateGeneral(id, nil, event.Settings{})
	if err != nil {
		t.Fatal(err)
	}
	assertGeneral(t, resumed.Info())
	if resumed.Info().Cwd != cwd {
		t.Fatal("retry changed directory")
	}
	if err := resumed.Close(""); err != nil {
		t.Fatal(err)
	}
	if err := restarted.Delete(context.Background(), id, false, false); err != nil {
		t.Fatal(err)
	}
	if data, err := os.ReadFile(keep); err != nil || string(data) != "persist" {
		t.Fatalf("deleted files: %s %v", data, err)
	}
}

func TestGeneralInvalidIDAndSymlink(t *testing.T) {
	for _, boundary := range []string{"invalid-id", "root-symlink", "session-symlink", "permissive-root", "permissive-session", "root-file", "session-file"} {
		t.Run(boundary, func(t *testing.T) {
			m, deps := generalManager(t)
			id := event.NewID()
			outside := t.TempDir()
			switch boundary {
			case "invalid-id":
				id = "../escape"
			case "root-symlink":
				if err := os.Symlink(outside, filepath.Join(deps.Dir, "general")); err != nil {
					t.Fatal(err)
				}
			case "permissive-root", "permissive-session", "root-file", "session-file":
				path := filepath.Join(deps.Dir, "general")
				if strings.HasSuffix(boundary, "session") || boundary == "session-file" {
					if err := os.Mkdir(path, 0o700); err != nil {
						t.Fatal(err)
					}
					path = filepath.Join(path, id)
				}
				if strings.HasSuffix(boundary, "file") {
					if err := os.WriteFile(path, nil, 0o600); err != nil {
						t.Fatal(err)
					}
				} else {
					if err := os.Mkdir(path, 0o755); err != nil {
						t.Fatal(err)
					}
					if err := os.Chmod(path, 0o755); err != nil {
						t.Fatal(err)
					}
				}
			case "session-symlink":
				if err := os.Mkdir(filepath.Join(deps.Dir, "general"), 0o700); err != nil {
					t.Fatal(err)
				}
				if err := os.Symlink(outside, filepath.Join(deps.Dir, "general", id)); err != nil {
					t.Fatal(err)
				}
			}
			if _, err := m.CreateGeneral(id, nil, event.Settings{}); err == nil {
				t.Fatal("unsafe allocation accepted")
			}
			entries, err := os.ReadDir(outside)
			if err != nil || len(entries) != 0 {
				t.Fatalf("outside writes: %v %v", entries, err)
			}
			if boundary == "invalid-id" {
				if _, err := os.Stat(
					filepath.Join(deps.Dir, "general"),
				); !errors.Is(
					err,
					os.ErrNotExist,
				) {
					t.Fatalf("invalid id caused writes: %v", err)
				}
			}
		})
	}
}

func TestGeneralModeCollisionAndMissingDirectoryRetry(t *testing.T) {
	m, deps := generalManager(t)
	plainID := event.NewID()
	if _, err := m.Create(plainID, t.TempDir(), nil, event.Settings{}, nil); err != nil {
		t.Fatal(err)
	}
	if _, err := m.CreateGeneral(
		plainID,
		nil,
		event.Settings{},
	); !errors.Is(
		err,
		ErrInvalid,
	) {
		t.Fatalf("plain collision: %v", err)
	}
	if _, err := os.Stat(filepath.Join(deps.Dir, "general")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("collision allocated: %v", err)
	}
	id := event.NewID()
	s, err := m.CreateGeneral(id, nil, event.Settings{})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := m.Create(
		id,
		t.TempDir(),
		nil,
		event.Settings{},
		nil,
	); !errors.Is(
		err,
		ErrInvalid,
	) {
		t.Fatalf("general collision: %v", err)
	}
	cwd := s.Info().Cwd
	if err := os.Rename(cwd, cwd+".missing"); err != nil {
		t.Fatal(err)
	}
	if _, err := m.CreateGeneral(id, nil, event.Settings{}); err != nil {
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
	again, err := restarted.CreateGeneral(id, nil, event.Settings{})
	if err != nil {
		t.Fatal(err)
	}
	assertGeneral(t, again.Info())
	if again.Info().Cwd != cwd {
		t.Fatal("retry changed cwd")
	}
	if _, err := os.Stat(cwd); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("retry reallocated removed directory: %v", err)
	}
}

func TestGeneralInstructionBoundary(t *testing.T) {
	m, deps := generalManager(t)
	if err := os.WriteFile(
		filepath.Join(deps.Dir, "AGENTS.md"),
		[]byte("state ancestor poison"),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	id := event.NewID()
	cwd := filepath.Join(deps.Dir, "general", id)
	if err := os.MkdirAll(cwd, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(
		filepath.Join(cwd, "AGENTS.md"),
		[]byte("own instructions"),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	config := t.TempDir()
	m.deps.ConfigDir = config
	if err := os.WriteFile(
		filepath.Join(config, "AGENTS.md"),
		[]byte("global instructions"),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	s, err := m.CreateGeneral(id, nil, event.Settings{})
	if err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	instructions := s.state.Session.Instructions
	s.mu.Unlock()
	if strings.Contains(instructions, "state ancestor poison") ||
		!strings.Contains(instructions, "own instructions") ||
		!strings.Contains(instructions, "global instructions") {
		t.Fatalf("instructions: %s", instructions)
	}
}

func TestGeneralForkRetryKeepsSharedDirectory(t *testing.T) {
	m, deps := generalManager(t)
	source, target := event.NewID(), event.NewID()
	s, err := m.CreateGeneral(source, nil, event.Settings{})
	if err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	err = s.appendLocked(
		event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "turn"}},
	)
	if err == nil {
		err = s.appendLocked(
			event.Event{
				Type:    event.TypeMessage,
				Message: &event.Message{Message: llm.Message{Role: llm.Assistant, Text: "prefix"}},
			},
		)
	}
	s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	fork, err := m.Fork(context.Background(), source, target, 3)
	if err != nil {
		t.Fatal(err)
	}
	assertGeneral(t, fork.Info())
	if fork.Info().Cwd != s.Info().Cwd {
		t.Fatal("fork did not share cwd")
	}
	if err := m.Shutdown(); err != nil {
		t.Fatal(err)
	}
	restarted, err := NewManager(deps)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = restarted.Shutdown() }()
	again, err := restarted.CreateGeneral(target, nil, event.Settings{})
	if err != nil {
		t.Fatal(err)
	}
	assertGeneral(t, again.Info())
	if again.Info().Cwd != s.Info().Cwd {
		t.Fatal("fork retry changed cwd")
	}
	if _, err := os.Stat(
		filepath.Join(deps.Dir, "general", target),
	); !errors.Is(
		err,
		os.ErrNotExist,
	) {
		t.Fatalf("fork retry allocated: %v", err)
	}
}
