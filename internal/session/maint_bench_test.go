package session

import (
	"fmt"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/shell"
)

func BenchmarkInfoError(b *testing.B) {
	for _, size := range []int{32, 300, 1 << 20} {
		b.Run(fmt.Sprint(size), func(b *testing.B) {
			s := &Session{shells: shell.New(nil)}
			b.Cleanup(s.shells.Close)
			s.state.Ended = &event.TurnEnd{
				ID:     "turn",
				Status: event.Failed,
				Error:  strings.Repeat("x", size),
			}
			b.ReportAllocs()
			for b.Loop() {
				_ = s.Info()
			}
		})
	}
}

func BenchmarkActivityWindow(b *testing.B) {
	for _, keep := range []int{0, 10, 10000} {
		b.Run(fmt.Sprint(keep), func(b *testing.B) {
			spans := make([]Span, 10000)
			start := time.Date(2026, 1, 1, 0, 0, 0, 0, time.UTC)
			for i := range spans {
				spans[i] = Span{
					Kind:  SpanTool,
					Start: start.Add(time.Duration(i) * time.Second),
					End:   start.Add(time.Duration(i+1) * time.Second),
				}
			}
			since := start.Add(time.Duration(len(spans)-keep) * time.Second)
			b.ReportAllocs()
			for b.Loop() {
				_ = within(spans, since)
			}
		})
	}
}

func BenchmarkCompanionBatch(b *testing.B) {
	for _, count := range []int{1, 32, 1000} {
		b.Run(fmt.Sprint(count), func(b *testing.B) {
			s := &Session{}
			for i := range count {
				s.events = append(
					s.events,
					event.Event{
						Seq:   uint64(i + 1),
						Time:  time.Date(2026, 1, 1, 0, 0, i, 0, time.UTC),
						Type:  event.TypeInput,
						Input: &event.Input{ID: fmt.Sprint(i), Text: strings.Repeat("source", 32)},
					},
				)
			}
			b.ReportAllocs()
			for b.Loop() {
				if _, err := s.companionBatch(); err != nil {
					b.Fatal(err)
				}
			}
		})
	}
}

func BenchmarkCompanionText(b *testing.B) {
	for _, text := range []struct{ name, text string }{
		{"ascii", strings.Repeat("x", 8192)},
		{"unicode", strings.Repeat("界", 4096)},
		{"invalid", strings.Repeat("x", 2048) + "\xff" + strings.Repeat("x", 8192)},
	} {
		b.Run(text.name, func(b *testing.B) {
			b.ReportAllocs()
			for b.Loop() {
				_ = boundedCompanionText(text.text, 4096)
			}
		})
	}
}
