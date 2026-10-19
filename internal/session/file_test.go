package session

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

func TestNativeFileSaveConflictAndFold(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	path := filepath.Join(h.dir, "note")
	if err := os.WriteFile(path, []byte("before\r\n"), 0o750); err != nil {
		t.Fatal(err)
	}
	opened, err := s.ReadFile("note")
	if err != nil {
		t.Fatal(err)
	}
	s.Claim("owner")
	if _, err := s.SaveFile(
		"watcher",
		File{Path: "note", Content: "wrong", Version: opened.Version},
	); !errors.Is(
		err,
		ErrNotController,
	) {
		t.Fatalf("control: %v", err)
	}
	saved, err := s.SaveFile(
		"owner",
		File{Path: "note", Content: "after\r\n", Version: opened.Version},
	)
	if err != nil {
		t.Fatal(err)
	}
	if saved.Version == opened.Version || saved.Content != "after\r\n" {
		t.Fatalf("saved: %+v", saved)
	}
	if _, err := s.SaveFile("owner", opened); !errors.Is(err, ErrConflict) {
		t.Fatalf("conflict: %v", err)
	}
	s.mu.Lock()
	if !s.state.Touched(path) || len(s.state.Messages) != 1 || len(s.state.Queue()) != 0 ||
		s.state.Title != "" ||
		s.state.Turn != "" {
		t.Errorf("incorrect fold: %+v", s.state)
	}
	s.mu.Unlock()
	changes := s.Changes()
	if len(changes) != 1 || changes[0].Edits != 1 || changes[0].HumanEdits != 1 {
		t.Fatalf("changes: %+v", changes)
	}
	info, _ := os.Stat(path)
	if info.Mode().Perm() != 0o750 {
		t.Fatalf("mode: %v", info.Mode())
	}
}

func TestNativeFileSecurity(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	outside := filepath.Join(t.TempDir(), "secret")
	if err := os.WriteFile(outside, []byte("secret"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outside, filepath.Join(h.dir, "link")); err != nil {
		t.Fatal(err)
	}
	if err := os.Link(outside, filepath.Join(h.dir, "hard")); err != nil {
		t.Fatal(err)
	}
	if err := os.Mkdir(filepath.Join(h.dir, ".git"), 0o700); err != nil {
		t.Fatal(err)
	}
	for _, path := range []string{"../secret", outside, "link", "hard", ".git/config", "./note", "a/../note"} {
		t.Run(path, func(t *testing.T) {
			if _, err := s.ReadFile(path); err == nil {
				t.Fatal("unsafe read accepted")
			}
		})
	}
}

func TestNativeFileSaveAfterCommitJournalFailure(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	path := filepath.Join(h.dir, "note")
	if err := os.WriteFile(path, []byte("before"), 0o600); err != nil {
		t.Fatal(err)
	}
	opened, err := s.ReadFile("note")
	if err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	s.journal.size = maxLogBytes
	s.mu.Unlock()
	opened.Content = "saved"
	_, err = s.SaveFile("owner", opened)
	var saved *SavedError
	if !errors.As(err, &saved) || saved.Code != "saved_unrecorded" ||
		!strings.Contains(err.Error(), "file saved") {
		t.Fatalf("partial error: %v", err)
	}
	data, err := os.ReadFile(path)
	if err != nil || string(data) != "saved" {
		t.Fatalf("file %q: %v", data, err)
	}
	if _, err := s.SaveFile("owner", opened); !errors.Is(err, ErrConflict) {
		t.Fatalf("retry: %v", err)
	}
}

func TestNativeFileRecoveryNeverWritesAndBoundsBaseline(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	path := filepath.Join(h.dir, "note")
	before := strings.Repeat("a", event.MaxBefore+1)
	if err := os.WriteFile(path, []byte(before), 0o600); err != nil {
		t.Fatal(err)
	}
	opened, err := s.ReadFile("note")
	if err != nil {
		t.Fatal(err)
	}
	opened.Content = "saved"
	if _, err := s.SaveFile("owner", opened); err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	if s.events[len(s.events)-1].FileEdit.Edit.Before != "" {
		t.Error("oversized baseline kept")
	}
	s.mu.Unlock()
	id := s.Info().ID
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte("external"), 0o600); err != nil {
		t.Fatal(err)
	}
	manager, err := NewManager(*h.manager.deps)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = manager.Shutdown() }()
	loaded, err := manager.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(path)
	if err != nil || string(data) != "external" {
		t.Fatalf("replay wrote %q: %v", data, err)
	}
	loaded.mu.Lock()
	defer loaded.mu.Unlock()
	if !loaded.state.Touched(path) || len(loaded.state.Messages) != 1 {
		t.Fatal("edit context not replayed")
	}
}

func TestNativeFileJournalWriteFailureIsSavedUncertain(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	path := filepath.Join(h.dir, "note")
	if err := os.WriteFile(path, []byte("before"), 0o600); err != nil {
		t.Fatal(err)
	}
	opened, err := s.ReadFile("note")
	if err != nil {
		t.Fatal(err)
	}
	if err := s.journal.file.Close(); err != nil {
		t.Fatal(err)
	}
	opened.Content = "saved"
	_, err = s.SaveFile("owner", opened)
	var saved *SavedError
	if !errors.As(err, &saved) || saved.Code != "saved_uncertain" {
		t.Fatalf("partial error: %v", err)
	}
	data, err := os.ReadFile(path)
	if err != nil || string(data) != "saved" {
		t.Fatalf("file %q: %v", data, err)
	}
}

func TestNativeFileShutdownDrainsSaveBeforeClosingJournal(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	if _, err := s.beginSave("owner"); err != nil {
		t.Fatal(err)
	}
	done := make(chan error, 1)
	go func() { done <- h.manager.Shutdown() }()
	deadline := time.Now().Add(5 * time.Second)
	for {
		s.mu.Lock()
		closing := s.closing
		s.mu.Unlock()
		if closing {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("shutdown did not begin")
		}
		time.Sleep(time.Millisecond)
	}
	select {
	case err := <-done:
		t.Fatalf("shutdown did not drain save: %v", err)
	default:
	}
	err := s.recordSave("owner", humanEdit(filepath.Join(h.dir, "note"), "before", "after"), nil)
	s.endSave()
	if err != nil {
		t.Fatal(err)
	}
	if err := <-done; err != nil {
		t.Fatal(err)
	}
}

func TestNativeFileSaveHoldsTurnsBackAndStartsThemAfter(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	if _, err := s.beginSave("owner"); err != nil {
		t.Fatal(err)
	}
	// input during a save is accepted, not refused or discarded.
	if err := s.Submit(
		"owner",
		event.Input{ID: event.NewID(), Mode: event.Queue, Text: "start"},
	); err != nil {
		t.Fatalf("submit during a save: %v", err)
	}
	s.mu.Lock()
	waiting := len(s.state.Queue()) == 1 && s.state.Turn == ""
	s.mu.Unlock()
	if !waiting {
		t.Fatal("a turn started during the save, or the input was lost")
	}
	s.endSave()
	s.mu.Lock()
	defer s.mu.Unlock()
	if len(s.state.Queue()) != 0 && s.state.Turn == "" {
		t.Fatal("the waiting input never started its turn")
	}
}

func TestNativeFileSaveWaitsOnlyForItsOwnSession(t *testing.T) {
	h := newHarness(t)
	busy := h.create(event.FullAccess)
	idle := h.create(event.FullAccess)
	busy.mu.Lock()
	busy.state.Turn = event.NewID()
	busy.mu.Unlock()
	if _, err := busy.beginSave("owner"); !errors.Is(err, ErrBusy) {
		t.Fatalf("save during a turn: %v", err)
	}
	// another session's turn does not hold a save back.
	if _, err := idle.beginSave("owner"); err != nil {
		t.Fatalf("save beside another session's turn: %v", err)
	}
	idle.endSave()
	busy.mu.Lock()
	busy.state.Turn = ""
	busy.mu.Unlock()
}
