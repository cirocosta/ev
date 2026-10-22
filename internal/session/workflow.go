package session

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

// RecoverWorkflowInput finishes a committed dispatch, without reopening a closed session.
func (s *Session) RecoverWorkflowInput() error {
	s.mu.Lock()
	run := s.state.Session.Routine
	if s.state.Closed || run == nil || run.Input == nil || s.state.Seen(run.Input.ID) {
		s.mu.Unlock()
		return nil
	}
	input := *run.Input
	s.mu.Unlock()
	return s.Submit("routine", input)
}

// WorkflowActive includes the committed dispatch before its first input arrives.
func (s *Session) WorkflowActive() bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	run := s.state.Session.Routine
	if s.state.Closed || run == nil {
		return false
	}
	return s.state.Turn != "" || (run.Input != nil && !s.state.Seen(run.Input.ID))
}

// RecoverWorkflows searches retained run headers, independent of current definitions.
func (m *Manager) RecoverWorkflows(ctx context.Context) error {
	infos, err := m.List()
	if err != nil {
		return err
	}
	failures := WorkflowRecoveryErrors{}
	for _, info := range infos {
		if err := ctx.Err(); err != nil {
			return err
		}
		if info.Routine == nil || !info.WorkflowPending {
			continue
		}
		if err := m.recoverWorkflow(info); err != nil {
			failures[info.Routine.ID] = fmt.Errorf("recover workflow run %s: %w", info.ID, err)
		}
	}
	if len(failures) > 0 {
		return failures
	}
	return nil
}

// WorkflowActive reports whether a workflow has an unsettled run.
func (m *Manager) WorkflowActive(id string) bool {
	infos, err := m.List()
	if err != nil {
		return true
	}
	for _, info := range infos {
		if info.Routine == nil || info.Routine.ID != id {
			continue
		}
		if info.WorkflowPending || info.Status == StatusRunning || info.Status == StatusApproval ||
			info.Status == StatusQuestion {
			return true
		}
	}
	return false
}

// WorkflowSeen finds an execution in retained session history.
func (m *Manager) WorkflowSeen(id string) bool {
	m.mu.Lock()
	_, loaded := m.sessions[id]
	m.mu.Unlock()
	if loaded {
		return true
	}
	header, err := readInitial(m.path(id))
	if err != nil || header.Type != event.TypeSession || header.Session == nil {
		return false
	}
	var state event.State
	return state.Apply(header) == nil
}

// ArchiveWorkflowSources discovers only completed curated archives outside automation ancestry.
func (m *Manager) ArchiveWorkflowSources(
	labels []string,
	learning bool,
) ([]event.WorkflowSource, error) {
	infos, err := m.List()
	if err != nil {
		return nil, err
	}
	byID := map[string]Info{}
	for _, info := range infos {
		byID[info.ID] = info
	}
	var out []event.WorkflowSource
	for _, info := range infos {
		if info.Review == nil || info.Archive == nil || !info.Archive.Complete ||
			info.Archive.KeepWorkspace {
			continue
		}
		if automationAncestor(info, byID) || (learning && !info.Review.Learning) ||
			!containsLabels(info.Review.Labels, labels) {
			continue
		}
		out = append(
			out,
			event.WorkflowSource{
				Kind:    "archive",
				ID:      info.ID,
				Version: info.Review.Time.UTC().Format(time.RFC3339Nano),
				Title:   info.Title,
				Summary: info.Review.Summary,
				Labels:  slices.Clone(info.Review.Labels),
				Time:    info.Review.Time,
				Record:  filepath.Join(m.deps.Dir, info.ID+".jsonl"),
			},
		)
	}
	return out, nil
}

func automationAncestor(info Info, infos map[string]Info) bool {
	seen := map[string]bool{}
	for {
		if info.Routine != nil || seen[info.ID] {
			return true
		}
		seen[info.ID] = true
		ancestor := workflowAncestor(info)
		if ancestor == "" {
			return false
		}
		parent, ok := infos[ancestor]
		if !ok {
			return true
		}
		info = parent
	}
}

func containsLabels(have, want []string) bool {
	for _, label := range want {
		if !slices.Contains(have, label) {
			return false
		}
	}
	return true
}

func workflowAncestor(info Info) string {
	if info.Parent != nil {
		return info.Parent.Session
	}
	if info.Fork != nil {
		return info.Fork.Session
	}
	return ""
}

func workflowPending(state *event.State) bool {
	run := state.Session.Routine
	return !state.Closed && run != nil && run.Input != nil && !state.Seen(run.Input.ID)
}

// WorkflowRecoveryErrors isolates failed committed dispatches by workflow.
// Callers can expose these failures without blocking unrelated definitions.
type WorkflowRecoveryErrors map[string]error

func (e WorkflowRecoveryErrors) Error() string { return "some workflow dispatches could not recover" }

// WorkflowFailures identifies the workflow fences and their visible errors.
func (e WorkflowRecoveryErrors) WorkflowFailures() map[string]error { return e }

func (m *Manager) recoverWorkflow(info Info) error {
	directory, err := os.Stat(info.Cwd)
	if err != nil {
		return fmt.Errorf("restore the run directory %s before retrying: %w", info.Cwd, err)
	}
	if !directory.IsDir() {
		return fmt.Errorf("restore the run directory %s before retrying", info.Cwd)
	}
	s, err := m.Get(info.ID)
	if err != nil {
		return err
	}
	return s.RecoverWorkflowInput()
}
