package session

import (
	"errors"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// DiagramRepair journals feedback only while this host still owns the turn.
func (t *turn) DiagramRepair(r event.DiagramRepair) error {
	t.s.mu.Lock()
	defer t.s.mu.Unlock()
	if t.s.state.Turn != t.id || t.id == "" {
		return errors.New("diagram repair belongs to an ended turn")
	}
	r.Turn = t.id
	r = diagramRepairReferences(r, t.s.events)
	return t.s.appendLocked(event.Event{Type: event.TypeDiagramRepair, DiagramRepair: &r})
}

func diagramRepairReferences(r event.DiagramRepair, events []event.Event) event.DiagramRepair {
	r.MessageSeq, r.ReplacementSeq = 0, 0
	bindOriginal := true
	for i := len(events) - 1; i >= 0; i-- {
		e := events[i]
		if e.Type == event.TypeTurnStart {
			break
		}
		if p := e.DiagramRepair; bindOriginal && p != nil && p.Target == r.Target &&
			p.MessageSeq != 0 {
			// a completed correction must not capture a new operation on identical text.
			if r.Status != "requested" || p.Status != "corrected" {
				r.MessageSeq = p.MessageSeq
				return r
			}
			bindOriginal = false
		}
		r = diagramAssistantReference(r, e)
	}
	return r
}

func diagramAssistantReference(r event.DiagramRepair, e event.Event) event.DiagramRepair {
	if e.Message == nil || e.Message.Role != llm.Assistant {
		return r
	}
	if r.MessageSeq == 0 && event.DiagramTarget(e.Message.Text) == r.Target {
		r.MessageSeq = e.Seq
	}
	if r.Status == "corrected" && r.ReplacementSeq == 0 {
		r.ReplacementSeq = e.Seq
	}
	return r
}
