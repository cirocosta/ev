package session

import (
	"fmt"
	"path/filepath"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/shell"
)

// BenchmarkInfo measures listing metadata on already loaded session logs.
// fixture creation and replay happen before the timer starts.
func BenchmarkInfo(b *testing.B) {
	for _, source := range []bool{false, true} {
		name := "no_source"
		if source {
			name = "with_source"
		}
		for _, trailing := range []int{0, 100, 10_000} {
			b.Run(fmt.Sprintf("%s/meta=%d", name, trailing), func(b *testing.B) {
				s := benchmarkInfoSession(b, source, trailing)
				b.ReportAllocs()
				b.ResetTimer()
				for b.Loop() {
					_ = s.Info()
				}
			})
		}
	}
}

// BenchmarkInfoCompanion measures listings on long-lived companion sessions.
func BenchmarkInfoCompanion(b *testing.B) {
	for _, exchanges := range []int{10, 1_000} {
		b.Run(fmt.Sprintf("exchanges=%d", exchanges), func(b *testing.B) {
			s := benchmarkCompanionInfoSession(b, exchanges)
			b.ReportAllocs()
			b.ResetTimer()
			for b.Loop() {
				_ = s.Info()
			}
		})
	}
}

func benchmarkCompanionInfoSession(b *testing.B, exchanges int) *Session {
	b.Helper()
	root := event.NewID()
	id := event.CompanionID(root)
	at := time.Date(2026, 1, 2, 3, 4, 5, 0, time.UTC)
	events := make([]event.Event, 0, exchanges+1)
	events = append(events, event.Event{
		Seq: 1, Time: at, Type: event.TypeSession,
		Session: &event.Session{ID: id, Companion: &event.Companion{Root: root}},
	})
	for i := range exchanges {
		at = at.Add(time.Second)
		exchange := fmt.Sprintf("exchange-%d", i)
		events = append(events, event.Event{
			Seq: uint64(len(events) + 1), Time: at, Type: event.TypeCompanionExchange,
			CompanionExchange: &event.CompanionExchange{
				Input:       "inspect the latest work",
				Reply:       llm.Message{Role: llm.Assistant, Text: "work is in progress"},
				Observation: event.Observation{Companion: id, Exchange: exchange},
			},
		})
	}
	var state event.State
	for _, e := range events {
		if err := state.Apply(e); err != nil {
			b.Fatalf("apply companion event %d: %v", e.Seq, err)
		}
	}
	s := &Session{state: state, events: events, shells: shell.New(nil)}
	b.Cleanup(s.shells.Close)
	return s
}

func benchmarkInfoSession(b *testing.B, source bool, trailingMeta int) *Session {
	b.Helper()
	m, err := NewManager(Deps{Dir: filepath.Join(b.TempDir(), "sessions")})
	if err != nil {
		b.Fatal(err)
	}
	b.Cleanup(func() { _ = m.Shutdown() })

	id := event.NewID()
	var events []event.Event
	if source {
		events = longLog(id, 100, 40)
	} else {
		events = []event.Event{{
			Seq: 1, Time: time.Date(2026, 1, 2, 3, 4, 5, 0, time.UTC),
			Type: event.TypeSession,
			Session: &event.Session{
				ID: id, Cwd: "/tmp", Settings: event.Settings{Model: "fake"},
			},
		}}
	}
	at := events[len(events)-1].Time
	for i := range trailingMeta {
		at = at.Add(time.Second)
		title := fmt.Sprintf("metadata %d", i)
		events = append(events, event.Event{
			Seq: uint64(len(events) + 1), Time: at, Type: event.TypeMeta,
			Meta: &event.MetaChange{Title: &title},
		})
	}
	writeEvents(b, m.deps.Dir, id, events)
	s, err := m.Get(id)
	if err != nil {
		b.Fatal(err)
	}
	return s
}
