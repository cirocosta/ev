package session

import (
	"os"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestCodeModeHistoricalShellIDsSurviveReloadAndFork(t *testing.T) {
	for _, fork := range []bool{false, true} {
		t.Run(map[bool]string{false: "reload", true: "fork"}[fork], func(t *testing.T) {
			m, err := NewManager(Deps{Dir: t.TempDir()})
			if err != nil {
				t.Fatal(err)
			}
			defer func() { _ = m.Shutdown() }()
			source, target, inner := event.NewID(), event.NewID(), event.NewID()
			events := []event.Event{
				{Type: event.TypeSession, Session: &event.Session{ID: source, Cwd: t.TempDir()}},
				{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "turn"}},
				{Type: event.TypeMessage, Message: &event.Message{Message: llm.Message{
					Role: llm.Assistant, ToolCalls: []llm.ToolCall{{ID: "outer", Name: "codemode"}},
				}}},
				{
					Type: event.TypeMessage,
					Message: &event.Message{ParentCall: "outer", Message: llm.Message{
						Role: llm.Assistant, ToolCalls: []llm.ToolCall{{ID: inner, Name: "shell"}},
					}},
				},
				{Type: event.TypeMessage, Message: &event.Message{
					ParentCall: "outer",
					Message:    llm.Message{Role: llm.Tool, ToolCallID: inner, Text: "historical"},
					Facts:      &event.Facts{Shell: &event.ShellFacts{ID: "sh42"}},
				}},
				{Type: event.TypeMessage, Message: &event.Message{Message: llm.Message{
					Role: llm.Tool, ToolCallID: "outer", Text: "summary",
				}}},
				{Type: event.TypeTurnEnd, TurnEnd: &event.TurnEnd{ID: "turn", Status: event.Done}},
			}
			var data []byte
			for i, e := range events {
				e.Seq = uint64(i + 1)
				encoded, err := encode(e)
				if err != nil {
					t.Fatal(err)
				}
				data = append(data, encoded...)
			}
			if err := os.WriteFile(m.path(source), data, 0o600); err != nil {
				t.Fatal(err)
			}
			var s *Session
			if fork {
				s, err = m.Fork(t.Context(), source, target, 6)
			} else {
				s, err = m.Get(source)
			}
			if err != nil {
				t.Fatal(err)
			}
			result, err := s.shells.Run(t.Context(), "true", s.Info().Cwd, 0)
			if err != nil {
				t.Fatal(err)
			}
			if result.ID != "sh43" {
				t.Fatalf("fresh shell aliases nested history: %s", result.ID)
			}
		})
	}
}
