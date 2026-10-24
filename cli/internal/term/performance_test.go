package term

import (
	"io"
	"strings"
	"testing"

	"github.com/cirocosta/ev/sdk/go/event"
	llm "github.com/cirocosta/ev/sdk/go/message"
)

func BenchmarkFit(b *testing.B) {
	for name, text := range map[string]string{
		"short":   "running the tests",
		"long":    strings.Repeat("long status label ", 100),
		"unicode": strings.Repeat("界 e\u0301 ", 30),
	} {
		b.Run(name, func(b *testing.B) {
			b.ReportAllocs()
			for b.Loop() {
				_ = fit(text, 80)
			}
		})
	}
}

func BenchmarkLatestDraw(b *testing.B) {
	for _, lines := range []int{4, 400} {
		b.Run(string(rune('a'+lines/100)), func(b *testing.B) {
			e := NewEditor(io.Discard, 80, 24)
			e.latest = strings.Repeat("line\twith output and 界\n", lines)
			b.ReportAllocs()
			for b.Loop() {
				e.Draw()
			}
		})
	}
}

func BenchmarkLineRows(b *testing.B) {
	text := strings.Repeat("line with output\n", 400)
	b.ReportAllocs()
	for b.Loop() {
		_ = lineRows(text, 80)
	}
}

func BenchmarkFailedPreview(b *testing.B) {
	text := strings.Repeat("line with output\n", 400)
	v := NewView(io.Discard, ViewOptions{Color: true})
	b.ReportAllocs()
	for b.Loop() {
		if err := v.preview(text); err != nil {
			b.Fatal(err)
		}
	}
}

func BenchmarkAssistantText(b *testing.B) {
	v := NewView(io.Discard, ViewOptions{})
	m := &event.Message{
		Message: llm.Message{
			Role: llm.Assistant,
			Text: strings.Repeat("a plain answer to the question. ", 200),
		},
	}
	b.ReportAllocs()
	for b.Loop() {
		if err := v.assistant(m); err != nil {
			b.Fatal(err)
		}
	}
}

func BenchmarkClip(b *testing.B) {
	text := strings.Repeat("line with output 界\n", 400)
	b.ReportAllocs()
	for b.Loop() {
		_ = clip(text, 200)
	}
}
