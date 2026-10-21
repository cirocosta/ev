package session

import (
	"errors"
	"fmt"
	"path/filepath"
	"slices"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/nativefile"
	"github.com/cirocosta/ev/internal/skill"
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
	// a managed session's files are its workspace's while it is intact.
	if err := s.verifyWorkspace(); err != nil {
		return File{}, err
	}
	s.mu.Lock()
	cwd := s.state.Session.Cwd
	s.mu.Unlock()
	return readFile(cwd, path)
}

// ReadSkillFile reads a file beneath an exact captured skill location.
func (s *Session) ReadSkillFile(location, path string) (File, error) {
	root, err := s.skillRoot(location)
	if err != nil {
		return File{}, err
	}
	return readFile(root, path)
}

func readFile(root, path string) (File, error) {
	h, err := nativefile.Open(root, path)
	if err != nil {
		return File{}, err
	}
	defer h.Close()
	return h.Read()
}

// SaveFile writes a human edit of an idle session. Saves on a server run
// one at a time, without holding the session over the filesystem work;
// turns that would start meanwhile wait for it. Shutdown drains saves
// before closing logs.
func (s *Session) SaveFile(client string, file File) (File, error) {
	if err := s.verifyWorkspace(); err != nil {
		return File{}, err
	}
	return s.saveFile(client, "", file)
}

// SaveSkillFile edits a file beneath an exact captured skill location.
func (s *Session) SaveSkillFile(client, location string, file File) (File, error) {
	root, err := s.skillRoot(location)
	if err != nil {
		return File{}, err
	}
	return s.saveFile(client, root, file)
}

func (s *Session) saveFile(client, root string, file File) (File, error) {
	cwd, err := s.beginSave(client)
	if err != nil {
		return File{}, err
	}
	defer s.endSave()
	if root != "" {
		cwd = root
	}
	h, err := nativefile.Open(cwd, file.Path)
	if err != nil {
		return File{}, err
	}
	defer h.Close()
	before, saved, committed, saveErr := h.Save(file)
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
	// the log takes a human edit only between turns.
	if s.state.Turn != "" {
		return "", ErrBusy
	}
	if err := s.deps.work.reserve(); err != nil {
		return "", err
	}
	s.saving = true
	s.saves.Add(1)
	return s.state.Session.Cwd, nil
}

// endSave lets the server save again and starts the turn that waited.
func (s *Session) endSave() {
	s.deps.work.release()
	s.mu.Lock()
	s.saving = false
	s.startTurnLocked()
	s.mu.Unlock()
	s.saves.Done()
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

// skillRoot selects only the immutable catalog captured for this session.
func (s *Session) skillRoot(location string) (string, error) {
	s.mu.Lock()
	found := location != "" && slices.ContainsFunc(
		s.state.Session.Skills,
		func(entry skill.Skill) bool { return entry.Path == location },
	)
	s.mu.Unlock()
	if !found {
		return "", errors.New(
			"skill location is not in this session's catalog; open the skill from its call",
		)
	}
	// discovery captured canonical paths; reject roots now redirected by links.
	// this validates the path, not a pinned directory identity across operations.
	root := filepath.Dir(location)
	canonical, err := filepath.EvalSymlinks(root)
	if err != nil {
		return "", err
	}
	if !filepath.IsAbs(root) || canonical != root {
		return "", errors.New(
			"skill directory is no longer canonical; rediscover the skill before editing",
		)
	}
	return root, nil
}
