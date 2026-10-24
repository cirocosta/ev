package session

import (
	"context"
	"encoding/json"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestCompanionNestedAuditExcluded(t *testing.T) {
	const secret = "distinctive-private-read-982471"
	h := newHarness(t)
	s := h.create(event.FullAccess)
	events := []event.Event{
		{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "turn"}},
		{
			Type: event.TypeMessage,
			Message: &event.Message{
				Message: llm.Message{
					Role:      llm.Assistant,
					ToolCalls: []llm.ToolCall{{ID: "outer", Name: "codemode"}},
				},
			},
		},
		{
			Type: event.TypeMessage,
			Message: &event.Message{
				ParentCall: "outer",
				Message: llm.Message{
					Role: llm.Assistant,
					ToolCalls: []llm.ToolCall{
						{
							ID:        "11111111111111111111111111111111",
							Name:      "read",
							Arguments: json.RawMessage(`{"path":"` + secret + `"}`),
						},
					},
				},
			},
		},
		{
			Type: event.TypeMessage,
			Message: &event.Message{
				ParentCall: "outer",
				Message: llm.Message{
					Role:       llm.Tool,
					ToolCallID: "11111111111111111111111111111111",
					Text:       secret,
				},
			},
		},
		{
			Type: event.TypeMessage,
			Message: &event.Message{
				Message: llm.Message{Role: llm.Tool, ToolCallID: "outer", Text: "count: 1"},
			},
		},
	}
	s.mu.Lock()
	for _, e := range events {
		if err := s.appendLocked(e); err != nil {
			s.mu.Unlock()
			t.Fatal(err)
		}
	}
	raw, _ := json.Marshal(s.events)
	main, _ := json.Marshal(s.state.Conversation())
	s.mu.Unlock()
	if !strings.Contains(string(raw), secret) || strings.Contains(string(main), secret) {
		t.Fatal("raw audit lost or main context leaked")
	}
	b, err := s.companionBatch()
	if err != nil {
		t.Fatal(err)
	}
	for _, source := range b.Sources {
		if source.Seq == s.events[len(s.events)-2].Seq ||
			source.Seq == s.events[len(s.events)-3].Seq {
			t.Fatal("audit source eligible")
		}
	}
	p := &fake{steps: []step{companionReply}}
	if _, err = h.manager.Observe(context.Background(), s.Info().ID, p); err != nil {
		t.Fatal(err)
	}
	request := auditRequestText(t, p.request(0))
	journal, err := h.manager.liveCompanion(s.Info().ID)
	if err != nil {
		t.Fatal(err)
	}
	exchanges, _ := json.Marshal(journal.state.CompanionExchanges)
	if strings.Contains(string(request), secret) || strings.Contains(string(exchanges), secret) {
		t.Fatal("audit leaked to companion")
	}
	if !strings.Contains(string(exchanges), "count: 1") {
		t.Fatal("outer result omitted")
	}
	for _, e := range events[2:4] {
		data, _ := json.Marshal(sourceRecord(e))
		if strings.Contains(string(data), secret) {
			t.Fatal("sourceRecord leaked audit payload")
		}
	}
}

func auditRequestText(t *testing.T, request llm.Request) string {
	t.Helper()
	data, err := json.Marshal(struct {
		Instructions string
		Messages     []llm.Message
	}{request.Instructions, request.Messages})
	if err != nil {
		t.Fatal(err)
	}
	return string(data)
}

func TestCompanionLegacyAuditContinuationOmitted(t *testing.T) {
	const secret = "old-private-audit-451234"
	content, _ := json.Marshal(
		event.Event{
			Type: event.TypeMessage,
			Message: &event.Message{
				ParentCall: "outer",
				Message:    llm.Message{Role: llm.Tool, Text: secret},
			},
		},
	)
	input, _ := json.Marshal(
		companionBatch{Sources: []companionSourceRecord{{Content: string(content)}}},
	)
	p := &pendingJournal{
		state: event.State{
			CompanionExchanges: []event.CompanionExchange{
				{Input: string(input), Reply: llm.Message{Role: llm.Assistant, Text: secret}},
			},
		},
	}
	if !companionHasAuditContext(p.state) {
		t.Fatal("legacy audit not detected")
	}
	request := auditRequestText(t, companionRequest(p, "safe next batch"))
	if strings.Contains(string(request), secret) {
		t.Fatal("legacy input or derived reply replayed")
	}
	p.state.CompanionContext = 1
	if companionHasAuditContext(p.state) {
		t.Fatal("durable boundary did not reset detection")
	}
}
