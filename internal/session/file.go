package session

import (
	"errors"
	"fmt"
	"path/filepath"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/nativefile"
	"github.com/cirocosta/ev/internal/tool"
)

// File is an existing UTF-8 file and its optimistic concurrency token.
type File = nativefile.File

// ErrConflict rejects a stale editor version.
var ErrConflict = nativefile.ErrConflict

// SavedError means rename committed: clients must retain drafts and offer reload.
type SavedError struct {
	Code  string
	Cause error
}

func (e *SavedError) Error() string {
	return fmt.Sprintf("file saved, but %s; reload the file before retrying: %v", e.Code, e.Cause)
}
func (e *SavedError) Unwrap() error { return e.Cause }

// ReadFile permits watchers to open a current file without control.
func (s *Session) ReadFile(path string) (File, error) {
	s.mu.Lock()
	cwd := s.state.Session.Cwd
	s.mu.Unlock()
	h, err := nativefile.Open(cwd, path)
	if err != nil {
		return File{}, err
	}
	defer h.Close()
	return h.Read()
}

// SaveFile reserves the entire manager before filesystem work, without holding
// the session owner over that work. Shutdown drains saves before closing logs.
func (s *Session) SaveFile(client string, file File) (File, error) {
	if len(file.Content) > nativefile.MaxSize || !utf8.ValidString(file.Content) {
		return File{}, errors.New("save UTF-8 content of at most 1 MiB")
	}
	cwd, err := s.beginSave(client)
	if err != nil {
		return File{}, err
	}
	defer s.saves.Done()
	defer s.deps.work.releaseSave()
	h, err := nativefile.Open(cwd, file.Path)
	if err != nil {
		return File{}, err
	}
	defer h.Close()
	before, err := h.Read()
	if err != nil {
		return File{}, err
	}
	if before.Version != file.Version {
		return File{}, ErrConflict
	}
	saved, committed, saveErr := h.Save(file)
	if !committed {
		return File{}, saveErr
	}
	facts := humanEdit(filepath.Join(cwd, file.Path), before.Content, file.Content)
	if err := s.recordSave(client, facts, saveErr); err != nil {
		return File{}, err
	}
	return saved, nil
}

func (s *Session) recordSave(client string, facts event.EditFacts, saveErr error) error {
	s.mu.Lock()
	if s.state.Touched(facts.Path) {
		facts.Before = ""
	}
	journalErr := s.appendLocked(
		event.Event{
			Type:     event.TypeFileEdit,
			FileEdit: &event.FileEdit{Client: client, Edit: facts},
		},
	)
	uncertain := s.broken != nil
	s.mu.Unlock()
	if journalErr != nil {
		code := "saved_unrecorded"
		if uncertain {
			code = "saved_uncertain"
		}
		return &SavedError{Code: code, Cause: errors.Join(journalErr, saveErr)}
	}
	if saveErr != nil {
		return &SavedError{Code: "saved_uncertain", Cause: saveErr}
	}
	return nil
}

func (s *Session) beginSave(client string) (string, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := s.actionLocked(client); err != nil {
		return "", err
	}
	if s.deps.work == nil {
		return "", errors.New("file saves require a session manager")
	}
	if err := s.deps.work.reserve(); err != nil {
		return "", err
	}
	s.saves.Add(1)
	return s.state.Session.Cwd, nil
}

func humanEdit(path, before, after string) event.EditFacts {
	_, added, removed := tool.Diff(path, before, after)
	f := event.EditFacts{
		Path:       path,
		BeforeHash: tool.Hash(before),
		AfterHash:  tool.Hash(after),
		Added:      added,
		Removed:    removed,
	}
	if len(before) <= event.MaxBefore {
		f.Before = before
	}
	return f
}
