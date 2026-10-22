package agent

import (
	"context"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/llm"
)

func TestSideQuestionNeverOffersOrExecutesTools(t *testing.T) {
	for _, test := range []struct {
		name    string
		message llm.Message
		fails   bool
	}{
		{"answer", llm.Message{Role: llm.Assistant, Text: "answer"}, false},
		{"empty", llm.Message{Role: llm.Assistant}, true},
		{"tools", llm.Message{Role: llm.Assistant, Text: "calling", ToolCalls: []llm.ToolCall{{ID: "c", Name: "shell"}}}, true},
		{"commentary", llm.Message{Role: llm.Assistant, Text: "working", Phase: "commentary"}, true},
		{"large", llm.Message{Role: llm.Assistant, Text: strings.Repeat("x", maxSideAnswer+1)}, true},
	} {
		t.Run(test.name, func(t *testing.T) {
			p := &scripted{answers: []func(llm.Request) (llm.Response, error){
				func(llm.Request) (llm.Response, error) { return llm.Response{Message: test.message}, nil },
			}}
			_, err := (Native{Provider: p}).SideQuestion(
				t.Context(),
				llm.Request{Tools: []llm.ToolSpec{{Name: "shell"}}},
			)
			if (err != nil) != test.fails || len(p.requests[0].Tools) != 0 {
				t.Fatalf("error = %v, offered tools = %+v", err, p.requests[0].Tools)
			}
		})
	}
}

type streamingSideProvider struct{}

func (streamingSideProvider) Model() string { return "streaming" }

func (streamingSideProvider) Complete(
	ctx context.Context,
	_ llm.Request,
	stream llm.Stream,
) (llm.Response, error) {
	stream.Text(strings.Repeat("x", maxSideAnswer+1))
	<-ctx.Done()
	return llm.Response{}, ctx.Err()
}

func TestSideQuestionCancelsOversizedStreams(t *testing.T) {
	_, err := (Native{Provider: streamingSideProvider{}}).SideQuestion(t.Context(), llm.Request{})
	if err == nil || !strings.Contains(err.Error(), "64 KiB") {
		t.Fatalf("error = %v", err)
	}
}
