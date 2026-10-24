package session

import (
	"encoding/json"
	"errors"
	"fmt"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

// closeCallsLocked answers the tool calls that have no result, since the
// turn ends without them. An open subagent call names its child, which
// may still run.
func (s *Session) closeCallsLocked(cause error) error {
	when := "the turn was interrupted"
	if errors.Is(cause, errRestarted) {
		when = restartedText
	}
	var err error
	for _, call := range s.state.OpenCalls() {
		text := when + " before a result was recorded; the outcome is unknown, check the state"
		if call.Name == tool.SubagentTool {
			text = when + " before a result was recorded; " + s.childHint(call)
		}
		err = errors.Join(
			err,
			s.endLocked(event.Event{Type: event.TypeMessage, Message: &event.Message{
				Message:    llm.Message{Role: llm.Tool, ToolCallID: call.ID, Text: text},
				Failed:     true,
				ParentCall: s.state.ParentCall(call.ID),
			}}),
		)
	}
	return err
}

// childHint names the child that a subagent call started and says how to
// wait for it again.
func (s *Session) childHint(call llm.ToolCall) string {
	var request tool.SubagentRequest
	_ = json.Unmarshal(call.Arguments, &request)
	if request.Action == "models" {
		return "model discovery was interrupted; call subagent with action=models to retry"
	}
	child := request.Session
	if child == "" {
		child = event.ChildID(s.state.Session.ID, call.ID)
	}
	where, again := "this machine", ""
	if request.Machine != "" {
		where, again = request.Machine, fmt.Sprintf(" and machine=%s", request.Machine)
	}
	return fmt.Sprintf(
		"subagent %s on %s may still run; call subagent with session=%s%s to wait for it",
		event.Short(child),
		where,
		child,
		again,
	)
}
