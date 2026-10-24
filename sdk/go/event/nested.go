package event

import (
	"errors"
	"slices"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

// callMessages puts nested calls first so interruption closes them before parents.
func (s *State) callMessages() []Message {
	if len(s.nestedMessages) == 0 {
		return s.Messages[s.turnMessages:]
	}
	messages := make([]Message, 0, len(s.nestedMessages)+len(s.Messages)-s.turnMessages)
	messages = append(messages, s.nestedMessages...)
	return append(messages, s.Messages[s.turnMessages:]...)
}

// ParentCall returns the audit call's parent in the current turn, even after its result.
func (s *State) ParentCall(callID string) string {
	for _, m := range s.nestedMessages {
		for _, c := range m.ToolCalls {
			if c.ID == callID {
				return m.ParentCall
			}
		}
	}
	return ""
}

func (s *State) checkNestedMessage(m *Message) error {
	if m.ParentCall == "" {
		if m.Role == llm.Tool && s.ParentCall(m.ToolCallID) != "" {
			return errors.New("nested result requires parent_call")
		}
		if m.Role == llm.Tool && s.hasNestedChildren(m.ToolCallID) &&
			slices.ContainsFunc(s.OpenCalls(), func(c llm.ToolCall) bool {
				return s.ParentCall(c.ID) == m.ToolCallID
			}) {
			return errors.New("parent result requires all nested calls to be resolved")
		}
		return nil
	}
	if m.Input != "" || m.Delegation != "" {
		return errors.New("nested message cannot deliver input")
	}
	calls := s.OpenCalls()
	if !s.hasNestedParent(m.ParentCall, calls) {
		return errors.New("parent_call requires an unresolved codemode call")
	}
	return s.checkNestedRole(m, calls)
}

func (s *State) hasNestedChildren(id string) bool {
	for i := range s.nestedMessages {
		m := &s.nestedMessages[i]
		if m.ParentCall == id && len(m.ToolCalls) > 0 {
			return true
		}
	}
	return false
}

func (s *State) hasNestedParent(id string, calls []llm.ToolCall) bool {
	return slices.ContainsFunc(calls, func(c llm.ToolCall) bool {
		return c.ID == id && c.Name == "codemode" && s.ParentCall(c.ID) == ""
	})
}

func (s *State) checkNestedRole(m *Message, calls []llm.ToolCall) error {
	switch m.Role {
	case llm.Assistant:
		if len(m.ToolCalls) == 0 || m.ToolCallID != "" {
			break
		}
		return s.checkNestedCalls(m.ToolCalls)
	case llm.Tool:
		if len(m.ToolCalls) == 0 && s.ParentCall(m.ToolCallID) == m.ParentCall &&
			slices.ContainsFunc(calls, func(c llm.ToolCall) bool { return c.ID == m.ToolCallID }) {
			return nil
		}
	}
	return errors.New("invalid nested message")
}

// nested IDs come from NewID, allowing clients to index collisions without
// allocating strings for unrelated provider-generated IDs.
func (s *State) checkNestedCalls(calls []llm.ToolCall) error {
	seen := map[string]bool{}
	for _, m := range s.callMessages() {
		for _, c := range m.ToolCalls {
			seen[c.ID] = true
		}
	}
	for _, c := range calls {
		if !ValidID(c.ID) || seen[c.ID] || c.Name == "codemode" {
			return errors.New("invalid or duplicate nested tool call")
		}
		seen[c.ID] = true
	}
	return nil
}
