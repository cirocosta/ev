package session

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/skill"
)

// CreateGeneral starts a project-free session in its own persistent directory.
// A retry uses the recorded cwd, including a fork's shared or missing directory.
func (m *Manager) CreateGeneral(
	id string,
	env []string,
	settings event.Settings,
) (*Session, error) {
	if !event.ValidID(id) {
		return nil, invalid{errors.New("session ids are 32 lowercase hex characters")}
	}
	s, a, err := m.reserveGeneral(id)
	if err != nil || a == nil {
		return matchGeneral(s, true, err)
	}
	defer func() {
		m.mu.Lock()
		delete(m.pending, id)
		close(a.done)
		m.mu.Unlock()
	}()
	s, err = m.loadOrInitializeGeneral(id, env, settings)
	if err != nil {
		return nil, err
	}
	m.mu.Lock()
	err = m.generalPublicationLocked(id, s)
	m.mu.Unlock()
	if err != nil {
		_ = s.shutdown()
		return nil, err
	}
	return s, nil
}

// reserveGeneral protects loading, recovery and initialization from other owners
// of this id, without holding the manager lock during disk work.
func (m *Manager) reserveGeneral(id string) (*Session, *projectAttempt, error) {
	for {
		m.awaitDeletion(id)
		m.mu.Lock()
		if m.closed {
			m.mu.Unlock()
			return nil, nil, ErrClosed
		}
		if a := m.pending[id]; a != nil {
			m.mu.Unlock()
			<-a.done
			continue
		}
		s, a, err := m.reserveGeneralLocked(id)
		m.mu.Unlock()
		return s, a, err
	}
}

func (m *Manager) reserveGeneralLocked(id string) (*Session, *projectAttempt, error) {
	if m.forking[id] != nil || m.deleting[id] != nil {
		return nil, nil, ErrProvisioning
	}
	if s := m.sessions[id]; s != nil {
		return s, nil, nil
	}
	if m.forkSources[id] != nil {
		return nil, nil, ErrProvisioning
	}
	a := &projectAttempt{done: make(chan struct{}), cancel: func() {}}
	m.pending[id] = a
	return nil, a, nil
}

func (m *Manager) loadOrInitializeGeneral(
	id string, env []string, settings event.Settings,
) (*Session, error) {
	s, err := m.load(id)
	if err == nil {
		if _, err := matchGeneral(s, true, nil); err != nil {
			_ = s.shutdown()
			return nil, err
		}
		return s, nil
	}
	if !errors.Is(err, os.ErrNotExist) {
		return nil, err
	}
	cwd, instructions, sources, catalog, err := m.prepareGeneral(id)
	if err != nil {
		return nil, err
	}
	return m.initializeSession(id, cwd, env, settings,
		&event.Session{General: true}, nil, instructions, sources, catalog)
}

func (m *Manager) generalPublicationLocked(id string, s *Session) error {
	if m.closed {
		return ErrClosed
	}
	if err := m.checkDeletingLocked(id, s.Info().Cwd, nil, nil); err != nil {
		return err
	}
	m.sessions[id] = s
	m.deps.touch()
	return nil
}

func matchGeneral(s *Session, general bool, err error) (*Session, error) {
	if err != nil {
		return nil, err
	}
	if s.Info().General != general {
		return nil, invalid{errors.New("session id belongs to a different creation mode")}
	}
	return s, nil
}

func (m *Manager) prepareGeneral(
	id string,
) (string, string, []event.InstructionSource, []skill.Skill, error) {
	root, err := os.OpenRoot(m.deps.Dir)
	if err != nil {
		return "", "", nil, nil, err
	}
	defer func() { _ = root.Close() }()
	general, err := privateGeneralRoot(root, "general")
	if err != nil {
		return "", "", nil, nil, err
	}
	defer func() { _ = general.Close() }()
	allocated, err := privateGeneralRoot(general, id)
	if err != nil {
		return "", "", nil, nil, err
	}
	defer func() { _ = allocated.Close() }()
	cwd, err := filepath.Abs(filepath.Join(m.deps.Dir, "general", id))
	if err != nil {
		return "", "", nil, nil, err
	}
	instructions, sources := managedInstructionSources(cwd, m.deps.ConfigDir)
	catalog, warnings := skill.DiscoverManaged(cwd, m.deps.ConfigDir)
	for _, warning := range warnings {
		instructions += "\nSkill discovery warning (skipped): " + warning
	}
	return cwd, instructions, sources, catalog, nil
}

func privateGeneralRoot(root *os.Root, name string) (*os.Root, error) {
	if err := root.Mkdir(name, 0o700); err != nil && !errors.Is(err, os.ErrExist) {
		return nil, err
	}
	info, err := root.Lstat(name)
	if err != nil {
		return nil, err
	}
	if !info.IsDir() || info.Mode().Perm() != 0o700 {
		return nil, fmt.Errorf(
			"general session directory %s must be a private directory, not a symlink",
			name,
		)
	}
	opened, err := root.OpenRoot(name)
	if err != nil {
		return nil, err
	}
	actual, err := opened.Stat(".")
	if err != nil || !os.SameFile(info, actual) {
		_ = opened.Close()
		return nil, fmt.Errorf(
			"general session directory %s changed during allocation; retry",
			name,
		)
	}
	return opened, nil
}
