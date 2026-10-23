package agent

import (
	"errors"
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
	benchmarkMaintCompaction(b, false)
}

func BenchmarkMaintFallbackCompaction(b *testing.B) {
	benchmarkMaintCompaction(b, true)
}

func benchmarkMaintCompaction(b *testing.B, fallback bool) {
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
			l.Window = count*1024/4 + 8192
			if fallback {
				p.err = errors.New("native compaction unsupported")
			}
			b.ReportAllocs()
			for b.Loop() {
				p.compactions = nil
				p.requests = nil
				if fallback {
					p.answers = []func(llm.Request) (llm.Response, error){text("summary")}
				}
				h := &host{messages: messages}
				if err := l.compact(b.Context(), h, new(llm.Usage), true); err != nil {
					b.Fatal(err)
				}
				if len(p.compactions) != 1 || len(h.compacts) != 1 {
					b.Fatalf("native=%d compacts=%d", len(p.compactions), len(h.compacts))
				}
			}
		})
	}
}
