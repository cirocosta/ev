package agent

import (
	"context"
	"errors"
	"os"
	"strings"
	"testing"

	"github.com/cirocosta/gx/internal/event"
	"github.com/cirocosta/gx/internal/llm"
	"github.com/cirocosta/gx/internal/shell"
	"github.com/cirocosta/gx/internal/tool"
)

// scripted answers requests in order with fixed responses or errors.
type scripted struct {
	answers  []func(llm.Request) (llm.Response, error)
	requests []llm.Request
}

func (s *scripted) Model() string { return "scripted" }

func (s *scripted) Complete(_ context.Context, r llm.Request, _ llm.Stream) (llm.Response, error) {
	s.requests = append(s.requests, r)
	if len(s.answers) == 0 {
		return llm.Response{}, errors.New("no answer left")
	}
	next := s.answers[0]
	s.answers = s.answers[1:]
	return next(r)
}

func text(t string) func(llm.Request) (llm.Response, error) {
	return func(llm.Request) (llm.Response, error) {
		return llm.Response{Message: llm.Message{Role: llm.Assistant, Text: t}}, nil
	}
}

func fail(err error) func(llm.Request) (llm.Response, error) {
	return func(llm.Request) (llm.Response, error) { return llm.Response{}, err }
}

// host keeps the conversation in memory.
type host struct {
	messages []llm.Message
	summary  string
}

func (h *host) Text(string)                 {}
func (h *host) Thinking()                   {}
func (h *host) Activity(string)             {}
func (h *host) Steer() (bool, error)        { return false, nil }
func (h *host) Conversation() []llm.Message { return h.messages }

func (h *host) Record(
	m event.Message,
) error {
	h.messages = append(h.messages, m.Message)
	return nil
}

func (h *host) Approve(context.Context, llm.ToolCall, string) (bool, error) { return true, nil }

func (h *host) Compacted(summary string, keep int) error {
	h.summary = summary
	h.messages = append(
		[]llm.Message{{Role: llm.Assistant, Text: summary}},
		h.messages[len(h.messages)-keep:]...)
	return nil
}

func loop(provider llm.Provider) *Loop {
	shells := shell.New(os.Environ())
	return &Loop{Provider: provider, Tools: tool.New(os.TempDir(), shells)}
}

func TestEmptyResponsesEndTheTurn(t *testing.T) {
	provider := &scripted{answers: []func(llm.Request) (llm.Response, error){
		text(""), text(""), text(""),
	}}
	_, err := loop(provider).Run(t.Context(), &host{})
	if !errors.Is(err, ErrEmptyResponse) {
		t.Fatalf("err = %v", err)
	}
}

func TestContextLimitCompactsAndRetries(t *testing.T) {
	provider := &scripted{answers: []func(llm.Request) (llm.Response, error){
		fail(llm.ErrContextLimit),
		text("the summary"),
		text("answer"),
	}}
	h := &host{messages: []llm.Message{
		{Role: llm.User, Text: strings.Repeat("old ", 100)},
		{Role: llm.Assistant, Text: strings.Repeat("answer ", 60)},
		{Role: llm.User, Text: "question"},
	}}
	l := loop(provider)
	l.Compactor = &Compactor{Provider: provider, Window: 1000}
	if _, err := l.Run(t.Context(), h); err != nil {
		t.Fatal(err)
	}
	if h.summary != "the summary" || h.messages[len(h.messages)-1].Text != "answer" {
		t.Fatalf("summary %q, messages %+v", h.summary, h.messages)
	}
	if retried := provider.requests[2].Messages; retried[0].Text != "the summary" {
		t.Fatalf("retried request starts with %+v", retried[0])
	}
}

func TestKeepNeverStartsWithAToolResult(t *testing.T) {
	messages := []llm.Message{
		{Role: llm.User, Text: "a"},
		{Role: llm.Assistant, ToolCalls: []llm.ToolCall{{ID: "c"}}},
		{Role: llm.Tool, ToolCallID: "c", Text: strings.Repeat("x", 4000)},
	}
	keep := keepFrom(messages, 10)
	if first := messages[len(messages)-keep]; first.Role == llm.Tool {
		t.Fatalf("kept messages start with a tool result: keep %d", keep)
	}
}

func TestNilCompactorNeverCompacts(t *testing.T) {
	var c *Compactor
	if err := c.MaybeCompact(t.Context(), &host{}, llm.Request{}, true); err != nil {
		t.Fatal(err)
	}
}
