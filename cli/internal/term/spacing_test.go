package term

import (
	"bytes"
	"testing"

	"github.com/cirocosta/ev/sdk/go/event"
	llm "github.com/cirocosta/ev/sdk/go/message"
)

func TestAssistantTextSeparatedFromToolResults(t *testing.T) {
	for _, markdown := range []bool{false, true} {
		t.Run(map[bool]string{false: "plain", true: "markdown"}[markdown], func(t *testing.T) {
			var out bytes.Buffer
			opts := ViewOptions{}
			if markdown {
				opts.Markdown = func(text string) string { return "  " + text + "\n" }
			}
			v := NewView(&out, opts)
			messages := []llm.Message{
				{Role: llm.Assistant, ToolCalls: []llm.ToolCall{{ID: "a", Name: "shell"}}},
				{Role: llm.Tool, ToolCallID: "a"},
				{
					Role:      llm.Assistant,
					Text:      "Both commits are ready.",
					ToolCalls: []llm.ToolCall{{ID: "b", Name: "shell"}, {ID: "c", Name: "shell"}},
				},
				{Role: llm.Tool, ToolCallID: "b"},
				{Role: llm.Tool, ToolCallID: "c"},
			}
			for _, m := range messages {
				if err := v.Apply(
					event.Event{Type: event.TypeMessage, Message: &event.Message{Message: m}},
				); err != nil {
					t.Fatal(err)
				}
			}
			text := "Both commits are ready."
			if markdown {
				text = "  " + text
			}
			want := "shell (done)\n\n" + text + "\n\nshell (done)\nshell (done)\n"
			if got := out.String(); got != want {
				t.Fatalf("got %q, want %q", got, want)
			}
		})
	}
}
