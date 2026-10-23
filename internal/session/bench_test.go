package session

import (
	"bytes"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// longLog returns the events of a finished session of turns turns, each
// with calls shell calls whose results hold about 1 KiB of output.
func longLog(id string, turns, calls int) []event.Event {
	at := time.Date(2026, 1, 2, 3, 4, 5, 0, time.UTC)
	output := strings.Repeat("ok  github.com/cirocosta/ev/internal/x 0.1s\n", 24)
	var events []event.Event
	add := func(e event.Event) {
		at = at.Add(time.Second)
		e.Seq, e.Time = uint64(len(events)+1), at
		events = append(events, e)
	}
	add(event.Event{Type: event.TypeSession, Session: &event.Session{
		ID: id, Cwd: "/tmp", Instructions: strings.Repeat("be brief. ", 200),
		Settings: event.Settings{Model: "fake", Effort: "medium"},
	}})
	for t := range turns {
		input := fmt.Sprintf("in%030d", t)
		turn := fmt.Sprintf("tu%030d", t)
		add(event.Event{Type: event.TypeInput, Input: &event.Input{
			ID: input, Text: "fix the failing test in package x", Mode: event.Queue,
		}})
		add(event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: turn}})
		add(event.Event{Type: event.TypeMessage, Message: &event.Message{
			Message: llm.Message{Role: llm.User, Text: "fix the failing test in package x"},
			Input:   input,
		}})
		for c := range calls {
			call := fmt.Sprintf("call-%d-%d", t, c)
			add(event.Event{Type: event.TypeMessage, Message: &event.Message{
				Message: llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{
					{
						ID:        call,
						Name:      "shell",
						Arguments: json.RawMessage(`{"command":"go test ./..."}`),
					},
				}},
				Call: &event.ModelCall{Start: at, DurationMS: 1200},
			}})
			code := 0
			add(event.Event{Type: event.TypeMessage, Message: &event.Message{
				Message: llm.Message{Role: llm.Tool, ToolCallID: call, Text: output},
				Facts: &event.Facts{Shell: &event.ShellFacts{
					ID: "sh1", ExitCode: &code, DurationMS: 100, OutputBytes: len(output),
				}},
				Run: &event.Run{Start: at, DurationMS: 100},
			}})
		}
		add(event.Event{Type: event.TypeMessage, Message: &event.Message{
			Message: llm.Message{Role: llm.Assistant, Text: "Fixed: the test now passes."},
		}})
		add(event.Event{Type: event.TypeTurnEnd, TurnEnd: &event.TurnEnd{
			ID: turn, Status: event.Done,
		}})
	}
	return events
}

// writeEvents writes events as the log of id in dir.
func writeEvents(tb testing.TB, dir, id string, events []event.Event) {
	tb.Helper()
	var b strings.Builder
	for _, e := range events {
		data, err := encode(e)
		if err != nil {
			tb.Fatal(err)
		}
		b.Write(data)
	}
	if err := os.WriteFile(filepath.Join(dir, id+".jsonl"), []byte(b.String()), 0o600); err != nil {
		tb.Fatal(err)
	}
}

func benchManager(b *testing.B) *Manager {
	b.Helper()
	m, err := NewManager(Deps{Dir: filepath.Join(b.TempDir(), "sessions")})
	if err != nil {
		b.Fatal(err)
	}
	return m
}

// BenchmarkLoad replays a log of about 8000 events.
func BenchmarkLoad(b *testing.B) {
	m := benchManager(b)
	id := event.NewID()
	writeEvents(b, m.deps.Dir, id, longLog(id, 100, 40))
	b.ReportAllocs()
	for b.Loop() {
		s, err := m.load(id)
		if err != nil {
			b.Fatal(err)
		}
		_ = s.journal.close()
	}
}

// BenchmarkReadEvents isolates decoding from disk access and the fold.
func BenchmarkReadEvents(b *testing.B) {
	for _, tc := range []struct {
		name string
		size int
	}{
		{name: "short", size: 64},
		{name: "long", size: 8192},
	} {
		b.Run(tc.name, func(b *testing.B) {
			var log bytes.Buffer
			encoder := json.NewEncoder(&log)
			for i := range 1000 {
				e := event.Event{
					Seq: uint64(i + 1), Type: event.TypeMessage,
					Message: &event.Message{Message: llm.Message{
						Role: llm.Tool, ToolCallID: "call", Text: strings.Repeat("x", tc.size),
					}},
				}
				if err := encoder.Encode(e); err != nil {
					b.Fatal(err)
				}
			}
			b.ReportAllocs()
			b.SetBytes(int64(log.Len()))
			for b.Loop() {
				events, ends, err := readEvents(bytes.NewReader(log.Bytes()))
				if err != nil || len(events) != 1000 || len(ends) != 1000 {
					b.Fatalf("read %d events, %d offsets: %v", len(events), len(ends), err)
				}
			}
		})
	}
}

// BenchmarkListUnloaded lists 300 logs that are not loaded.
func BenchmarkListUnloaded(b *testing.B) {
	m := benchManager(b)
	for range 300 {
		id := event.NewID()
		writeEvents(b, m.deps.Dir, id, longLog(id, 5, 10))
	}
	b.ReportAllocs()
	for b.Loop() {
		infos, err := m.List()
		if err != nil || len(infos) != 300 {
			b.Fatal(len(infos), err)
		}
	}
}

// BenchmarkListLoaded lists 300 loaded sessions.
func BenchmarkListLoaded(b *testing.B) {
	m := benchManager(b)
	for range 300 {
		id := event.NewID()
		writeEvents(b, m.deps.Dir, id, longLog(id, 5, 10))
		if _, err := m.Get(id); err != nil {
			b.Fatal(err)
		}
	}
	b.ReportAllocs()
	for b.Loop() {
		infos, err := m.List()
		if err != nil || len(infos) != 300 {
			b.Fatal(len(infos), err)
		}
	}
	_ = m.Shutdown()
}

// BenchmarkActivity reports the activity of 50 loaded sessions of about
// 800 events each.
func BenchmarkActivity(b *testing.B) {
	m := benchManager(b)
	for range 50 {
		id := event.NewID()
		writeEvents(b, m.deps.Dir, id, longLog(id, 10, 40))
		if _, err := m.Get(id); err != nil {
			b.Fatal(err)
		}
	}
	since := time.Date(2026, 1, 1, 0, 0, 0, 0, time.UTC)
	b.ReportAllocs()
	for b.Loop() {
		all, err := m.Activity(since)
		if err != nil || len(all) != 50 {
			b.Fatal(len(all), err)
		}
	}
	_ = m.Shutdown()
}

// BenchmarkDescribe separates uncached journal metadata from cached listings.
func BenchmarkDescribe(b *testing.B) {
	for _, turns := range []int{10, 100} {
		for _, observed := range []bool{false, true} {
			b.Run(fmt.Sprintf("turns=%d/observed=%t", turns, observed), func(b *testing.B) {
				m := benchManager(b)
				id := event.NewID()
				events := longLog(id, turns, 40)
				if observed {
					last := events[len(events)-1]
					events = append(
						events,
						event.Event{
							Seq:  last.Seq + 1,
							Time: last.Time.Add(time.Second),
							Type: event.TypeObservation,
							Observation: &event.Observation{
								Companion: event.CompanionID(id),
								Exchange:  "benchmark",
								Through:   last.Seq,
								Label: event.Label{
									Title:   "Observed",
									Summary: "Finished work",
									State:   event.LabelDone,
								},
							},
						},
					)
				}
				writeEvents(b, m.deps.Dir, id, events)
				b.ReportAllocs()
				for b.Loop() {
					info, err := m.describe(id)
					if err != nil || (observed && info.Label == nil) {
						b.Fatalf("describe: %+v %v", info, err)
					}
				}
			})
		}
	}
}
