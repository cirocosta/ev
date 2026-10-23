package term

import (
	"encoding/json"
	"fmt"
	"io"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/sdk/go/event"
	llm "github.com/cirocosta/ev/sdk/go/message"
)

// BenchmarkReplay renders 2000 shell calls and their results, as
// attaching to a long session does.
func BenchmarkReplay(b *testing.B) {
	output := `{"id":"sh1","exit_code":0,"output":"` + strings.Repeat("ok x 0.1s\\n", 80) + `"}`
	at := time.Date(2026, 1, 2, 3, 4, 5, 0, time.UTC)
	var events []event.Event
	for i := range 2000 {
		id := fmt.Sprint("c", i)
		events = append(
			events,
			event.Event{
				Seq:  uint64(2*i + 1),
				Time: at,
				Type: event.TypeMessage,
				Message: &event.Message{
					Message: llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{
						{
							ID:        id,
							Name:      "shell",
							Arguments: json.RawMessage(`{"command":"go test ./..."}`),
						},
					}},
				},
			},
			event.Event{
				Seq:  uint64(2*i + 2),
				Time: at,
				Type: event.TypeMessage,
				Message: &event.Message{
					Message: llm.Message{Role: llm.Tool, ToolCallID: id, Text: output},
				},
			},
		)
	}
	b.ReportAllocs()
	for b.Loop() {
		v := NewView(io.Discard, ViewOptions{Color: true})
		for _, e := range events {
			if err := v.Apply(e); err != nil {
				b.Fatal(err)
			}
		}
	}
}

// BenchmarkMarkdown renders an answer of about 2 KB.
func BenchmarkMarkdown(b *testing.B) {
	render := Markdown(func() int { return 100 })
	text := strings.Repeat(
		"Some **bold** words and a `code` span, then a list:\n\n- one\n- two\n\n",
		30,
	)
	b.ReportAllocs()
	for b.Loop() {
		_ = render(text)
	}
}
