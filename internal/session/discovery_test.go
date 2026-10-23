package session

import (
	"context"
	"encoding/json"
	"fmt"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

type catalogDelegate struct{ request tool.SubagentRequest }

func (*catalogDelegate) Machines(context.Context, tool.Call) (string, error) { return "", nil }

func (d *catalogDelegate) Observe(
	_ context.Context,
	_ tool.Call,
	r tool.SubagentRequest,
) tool.Result {
	d.request = r
	return tool.Result{Text: "catalog"}
}

func (*catalogDelegate) Stop(context.Context, tool.Call, tool.SubagentRequest) tool.Result {
	return tool.Result{}
}

func TestModelDiscoveryDoesNotCreateDelegation(t *testing.T) {
	transport := &catalogDelegate{}
	h := newHarnessWith(t, transport)
	s := h.create(event.FullAccess)
	s.mu.Lock()
	for i := 0; i < tool.MaxSubagents; i++ {
		call := fmt.Sprintf("launch%d", i)
		err := s.appendLocked(event.Event{Type: event.TypeDelegation, Delegation: &event.Delegation{
			Action:      "start",
			Child:       event.ChildID(s.state.Session.ID, call),
			Call:        call,
			Task:        "work",
			Permissions: event.FullAccess,
			Status:      "starting",
		}})
		if err != nil {
			s.mu.Unlock()
			t.Fatal(err)
		}
	}
	s.mu.Unlock()
	request := tool.SubagentRequest{Action: "models", Machine: "xps"}
	result := (&delegator{s: s, transport: transport}).Run(t.Context(), tool.Call{}, request)
	if result.Failed || result.Text != "catalog" || result.Facts != nil ||
		transport.request != request {
		t.Fatalf("result %+v, request %+v", result, transport.request)
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if len(s.state.Delegations) != tool.MaxSubagents {
		t.Fatalf("delegations %+v", s.state.Delegations)
	}
}

func TestInterruptedModelDiscoveryHasNoChildHint(t *testing.T) {
	s := &Session{}
	text := s.childHint(
		llm.ToolCall{
			ID:        "catalog",
			Arguments: json.RawMessage(`{"action":"models","machine":"xps"}`),
		},
	)
	if !strings.Contains(text, "discovery") || strings.Contains(text, "session=") ||
		strings.Contains(text, "may still run") {
		t.Fatalf("hint = %q", text)
	}
}
