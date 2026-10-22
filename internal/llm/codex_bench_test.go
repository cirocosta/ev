package llm

import (
	"encoding/json"
	"fmt"
	"strings"
	"testing"
)

// BenchmarkCodexRequest measures resident request assembly and JSON encoding,
// excluding network and disk, for legacy and complete output replay.
func BenchmarkCodexRequest(b *testing.B) {
	for _, turns := range []int{10, 100} {
		for _, full := range []bool{false, true} {
			b.Run(fmt.Sprintf("turns=%d/full=%t", turns, full), func(b *testing.B) {
				request := benchmarkCodexHistory(b, turns, full)
				c := &Codex{model: "benchmark"}
				b.Run("assemble", func(b *testing.B) {
					b.ReportAllocs()
					for b.Loop() {
						if body := c.structuredBody(request); len(body.Input) != turns*7 {
							b.Fatalf("input items = %d", len(body.Input))
						}
					}
				})
				b.Run("encode", func(b *testing.B) {
					b.ReportAllocs()
					for b.Loop() {
						if _, err := c.body(request); err != nil {
							b.Fatal(err)
						}
					}
				})
			})
		}
	}
}

func benchmarkCodexHistory(b *testing.B, turns int, full bool) Request {
	b.Helper()
	request := Request{Session: "benchmark", Instructions: "work on the project"}
	for turn := range turns {
		provider := "codex"
		if full {
			provider = codexOutputReplay
		}
		calls := []ToolCall{
			{
				ID:        fmt.Sprintf("%d-a", turn),
				Name:      "read_file",
				Arguments: json.RawMessage(`{"path":"one"}`),
			},
			{
				ID:        fmt.Sprintf("%d-b", turn),
				Name:      "read_file",
				Arguments: json.RawMessage(`{"path":"two"}`),
			},
		}
		replay := []json.RawMessage{
			json.RawMessage(
				`{"type":"reasoning","encrypted_content":"` + strings.Repeat(
					"x",
					8192,
				) + `","summary":[]}`,
			),
		}
		if full {
			replay = append(
				replay,
				json.RawMessage(
					`{"type":"message","role":"assistant","phase":"commentary","content":[{"type":"output_text","text":"checking files"}]}`,
				),
			)
			for _, call := range calls {
				data, err := json.Marshal(
					responseItem{
						Type:      "function_call",
						CallID:    call.ID,
						Name:      call.Name,
						Arguments: string(call.Arguments),
					},
				)
				if err != nil {
					b.Fatal(err)
				}
				// recorded calls leave their arguments to the message.
				replay = append(replay, withoutArguments(data))
			}
		}
		request.Messages = append(
			request.Messages,
			Message{Role: User, Text: "inspect the files"},
			Message{
				Role:      Assistant,
				Text:      "checking files",
				ToolCalls: calls,
				Replay: &Replay{
					Provider: provider,
					Model:    "benchmark",
					Items:    replay,
				},
			},
			Message{Role: Tool, ToolCallID: calls[0].ID, Text: strings.Repeat("a", 4096)},
			Message{Role: Tool, ToolCallID: calls[1].ID, Text: strings.Repeat("b", 4096)},
		)
	}
	return request
}
