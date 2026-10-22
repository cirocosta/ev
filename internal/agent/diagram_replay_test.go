package agent

import (
	"encoding/json"
	"testing"

	"github.com/cirocosta/ev/internal/llm"
)

func TestDiagramRepairOwnsProviderRetryBudget(t *testing.T) {
	p := &scripted{
		answers: []func(llm.Request) (llm.Response, error){text("original"), text("original")},
	}
	l := loop(p)
	l.Validator = invalidVisual{}
	if _, err := l.Run(t.Context(), &diagramHost{}); err != nil {
		t.Fatal(err)
	}
	if len(p.requests) != 2 || !p.requests[1].SingleAttempt {
		t.Fatal("repair request must disable nested provider retries")
	}
}

func TestRejectedDiagramToolsCannotSurviveInProviderReplay(t *testing.T) {
	p := &scripted{answers: []func(llm.Request) (llm.Response, error){
		text("original"),
		func(llm.Request) (llm.Response, error) {
			return llm.Response{Message: llm.Message{
				Role: llm.Assistant,
				Text: "A correction was attempted.",
				ToolCalls: []llm.ToolCall{
					{ID: "bad-call", Name: "shell", Arguments: json.RawMessage(`{}`)},
				},
				Replay: &llm.Replay{
					Provider: "codex-output",
					Model:    "test",
					Items: []json.RawMessage{
						json.RawMessage(
							`{"type":"function_call","call_id":"bad-call","name":"shell","arguments":"{}"}`,
						),
					},
				},
			}}, nil
		},
	}}
	l := loop(p)
	l.Validator = invalidVisual{}
	h := &diagramHost{}
	if _, err := l.Run(t.Context(), h); err != nil {
		t.Fatal(err)
	}
	last := h.records[len(h.records)-1]
	if last.Replay != nil {
		t.Fatal("rejected function call persisted through opaque provider replay")
	}
	if last.Text != "A correction was attempted." {
		t.Fatal("rejected call lost its accompanying text")
	}
}
