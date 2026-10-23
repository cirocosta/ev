package agent

import (
	"fmt"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/llm"
)

func BenchmarkMaintTranscript(b *testing.B) {
	for _, count := range []int{1, 100, 1000} {
		b.Run(fmt.Sprint(count), func(b *testing.B) {
			messages := make([]llm.Message, count)
			for i := range messages {
				messages[i] = llm.Message{Role: llm.User, Text: strings.Repeat("message ", 128)}
			}
			b.ReportAllocs()
			for b.Loop() {
				if transcript(messages) == "" {
					b.Fatal("empty transcript")
				}
			}
		})
	}
}

func BenchmarkMaintNativeCompaction(b *testing.B) {
	for _, count := range []int{10, 100} {
		b.Run(fmt.Sprint(count), func(b *testing.B) {
			messages := make([]llm.Message, count)
			for i := range messages {
				messages[i] = llm.Message{Role: llm.User, Text: strings.Repeat("message ", 128)}
			}
			p := &nativeProvider{
				result: llm.Response{
					Message: llm.Message{Role: llm.Assistant, Replay: nativeCheckpoint()},
				},
			}
			l := loop(p)
			l.Window = 100000
			b.ReportAllocs()
			for b.Loop() {
				p.compactions = nil
				h := &host{messages: messages}
				if err := l.compact(b.Context(), h, new(llm.Usage), true); err != nil {
					b.Fatal(err)
				}
			}
		})
	}
}
