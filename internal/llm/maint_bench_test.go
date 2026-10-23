package llm

import (
	"encoding/json"
	"fmt"
	"strings"
	"testing"
)

func BenchmarkMaintSSE(b *testing.B) {
	for _, count := range []int{1, 1000} {
		b.Run(fmt.Sprint(count), func(b *testing.B) {
			input := strings.Repeat(
				"data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello\"}\n\n",
				count,
			) + "data: [DONE]\n\n"
			b.ReportAllocs()
			for b.Loop() {
				seen := 0
				err := readSSE(strings.NewReader(input), func(data []byte) (bool, error) {
					if string(data) == "[DONE]" {
						return true, nil
					}
					var event responseEvent
					if err := json.Unmarshal(data, &event); err != nil {
						return false, err
					}
					seen++
					return false, nil
				})
				if err != nil || seen != count {
					b.Fatalf("events=%d error=%v", seen, err)
				}
			}
		})
	}
}

func BenchmarkMaintImage(b *testing.B) {
	for _, size := range []int{0, 3, 1 << 20} {
		b.Run(fmt.Sprint(size), func(b *testing.B) {
			data := make([]byte, size)
			budget := imageBudget{blob: func(string) ([]byte, error) { return data, nil }}
			attachment := Attachment{Mime: "image/png"}
			b.ReportAllocs()
			for b.Loop() {
				if part := budget.part(
					attachment,
				); !strings.HasPrefix(
					part.ImageURL,
					"data:image/png;base64,",
				) {
					b.Fatal("missing image")
				}
			}
		})
	}
}

func BenchmarkMaintChatRequest(b *testing.B) {
	for _, count := range []int{0, 1, 32} {
		b.Run(fmt.Sprint(count), func(b *testing.B) {
			request := Request{Messages: []Message{{Role: User, Text: "inspect"}}}
			for i := range count {
				request.Tools = append(
					request.Tools,
					ToolSpec{
						Name:       fmt.Sprint("tool", i),
						Parameters: json.RawMessage(`{"type":"object"}`),
					},
				)
				request.Messages = append(
					request.Messages,
					Message{Role: Assistant, ToolCalls: []ToolCall{
						{
							ID:        fmt.Sprint(i, "-a"),
							Name:      "read_file",
							Arguments: json.RawMessage(`{"path":"one"}`),
						},
						{
							ID:        fmt.Sprint(i, "-b"),
							Name:      "read_file",
							Arguments: json.RawMessage(`{"path":"two"}`),
						},
					}},
				)
			}
			c := Chat{model: "benchmark"}
			b.ReportAllocs()
			for b.Loop() {
				if _, err := c.body(request); err != nil {
					b.Fatal(err)
				}
			}
		})
	}
}

// includes request projection and JSON encoding, without disk or network work.
func BenchmarkMaintImageRequest(b *testing.B) {
	for _, provider := range []struct {
		name   string
		encode func(Request) ([]byte, error)
	}{
		{"codex", (&Codex{model: "benchmark"}).body},
		{"chat", (&Chat{model: "benchmark"}).body},
	} {
		b.Run(provider.name, func(b *testing.B) {
			for _, size := range []int{3, 1 << 20} {
				b.Run(fmt.Sprint(size), func(b *testing.B) {
					data := make([]byte, size)
					request := Request{
						Messages: []Message{
							{
								Role:        User,
								Text:        "inspect this image",
								Attachments: []Attachment{{Mime: "image/png", Ref: "image"}},
							},
						},
						Blob: func(string) ([]byte, error) { return data, nil },
					}
					b.ReportAllocs()
					for b.Loop() {
						if _, err := provider.encode(request); err != nil {
							b.Fatal(err)
						}
					}
				})
			}
		})
	}
}
