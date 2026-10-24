package event

import (
	"strconv"
	"testing"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

// BenchmarkOrdinaryToolFold keeps nested validation off the ordinary hot path,
// including native calls made after a completed code-mode invocation.
func BenchmarkOrdinaryToolFold(b *testing.B) {
	for _, nested := range []bool{false, true} {
		b.Run(strconv.FormatBool(nested), func(b *testing.B) {
			events := ordinaryFoldEvents(nested)
			want := 1000
			if nested {
				want += 2
			}
			b.ReportAllocs()
			for b.Loop() {
				var state State
				for _, e := range events {
					if err := state.Apply(e); err != nil {
						b.Fatal(err)
					}
				}
				if len(state.Messages) != want {
					b.Fatal("ordinary messages were lost")
				}
			}
		})
	}
}

func ordinaryFoldEvents(nested bool) []Event {
	events := []Event{start(), {Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}}}
	if nested {
		events = append(nestedPrefix(),
			Event{Type: TypeMessage, Message: &Message{
				ParentCall: "outer",
				Message: llm.Message{
					Role:       llm.Tool,
					ToolCallID: "11111111111111111111111111111111",
					Text:       "private",
				},
			}},
			message(llm.Message{Role: llm.Tool, ToolCallID: "outer", Text: "summary"}, ""))
	}
	for i := range 500 {
		id := strconv.Itoa(i)
		events = append(
			events,
			message(
				llm.Message{
					Role:      llm.Assistant,
					ToolCalls: []llm.ToolCall{{ID: id, Name: "read_file"}},
				},
				"",
			),
			message(llm.Message{Role: llm.Tool, ToolCallID: id, Text: "ok"}, ""),
		)
	}
	for i := range events {
		events[i].Seq = uint64(i + 1)
	}
	return events
}
