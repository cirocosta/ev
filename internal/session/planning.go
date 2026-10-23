package session

import (
	"context"
	"errors"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// SetPlanning changes mode only between turns, without creating a draft or work.
func (s *Session) SetPlanning(client string, enabled bool) error {
	if err := s.executableWorkspace(); err != nil {
		return err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := s.actionLocked(client); err != nil {
		return err
	}
	if s.planningBusyLocked() {
		return ErrBusy
	}
	if s.state.Goal != nil && s.state.Goal.Status == event.GoalWorking {
		return errors.New("pause the working goal before changing planning mode")
	}
	if s.state.Planning != nil && s.state.Planning.Enabled == enabled {
		return nil
	}
	return s.appendLocked(
		event.Event{
			Type:     event.TypePlanning,
			Planning: &event.PlanningChange{Enabled: enabled, Client: client},
		},
	)
}

func (s *Session) planningBusyLocked() bool {
	if s.saving || s.state.Turn != "" || len(s.state.Queue()) > 0 {
		return true
	}
	for _, d := range s.state.Delegations {
		// pausing delivery does not stop a child or consume its result.
		if !d.Terminal() || !d.Delivered {
			return true
		}
	}
	return false
}

const normalPlanningContext = "Planning mode is off. Earlier planning-mode guidance is historical, including inherited guidance from another session. Follow the user's current request normally within the existing permissions; do not treat a historical plan as authorization to implement it."

func (t *turn) prepare(ctx context.Context) error {
	if err := t.loadSkills(ctx); err != nil {
		return err
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	t.s.mu.Lock()
	defer t.s.mu.Unlock()
	body := t.planningBodyLocked()
	if body == "" {
		return nil
	}
	return t.s.appendLocked(event.Event{Type: event.TypeMessage, Message: &event.Message{
		Message: llm.Message{Role: llm.User, Text: body}, Planning: true,
	}})
}

func (t *turn) planningBodyLocked() string {
	state := &t.s.state
	body := normalPlanningContext
	planning := state.Planning
	if planning != nil && planning.Enabled {
		body = planningContext(planning.Path)
	}
	latest, inherited := "", false
	for i, message := range state.Messages {
		if !message.Planning {
			continue
		}
		inherited = true
		if i >= state.Compact.Start {
			latest = message.Text
		}
	}
	if latest == body {
		return ""
	}
	if planning == nil && !inherited {
		return ""
	}
	return body
}

func planningContext(path string) string {
	return "Planning mode is on. Do not implement the proposed work. Research repository facts with ordinary tools, then ask small rounds of focused questions only where answers materially change scope or design. Give a recommendation and tradeoffs for each question. Draft a concise plan early at " + path + ". This is an ordinary authoritative Markdown file, relative to the session directory. Use normal tools to create it only if missing; never overwrite an existing draft. Reread the current file before revising it because the user may have edited it. Iterate with focused edits. Include the objective, verified facts, assumptions, open questions, implementation steps, and validation. Keep unresolved choices visible rather than inventing answers. The plan tool remains a progress checklist, not this document. Planning mode does not change permissions or provide a sandbox; all existing instructions and approval requirements still apply."
}
