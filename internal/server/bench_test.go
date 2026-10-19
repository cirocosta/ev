package server

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/routine"
	"github.com/cirocosta/ev/internal/session"
)

// benchLog writes a finished log of turns turns, each with one shell
// call, and returns its id.
func benchLog(b *testing.B, dir, cwd string, turns int) string {
	b.Helper()
	id := event.NewID()
	at := time.Now().Add(-time.Hour)
	var lines strings.Builder
	seq := uint64(0)
	add := func(e event.Event) {
		seq++
		at = at.Add(time.Second)
		e.Seq, e.Time = seq, at
		data, err := json.Marshal(e)
		if err != nil {
			b.Fatal(err)
		}
		lines.Write(data)
		lines.WriteByte('\n')
	}
	add(event.Event{Type: event.TypeSession, Session: &event.Session{
		ID: id, Cwd: cwd, Settings: event.Settings{Model: "fake"},
		Instructions: strings.Repeat("be brief. ", 200),
	}})
	for t := range turns {
		input, turn := fmt.Sprintf("in%030d", t), fmt.Sprintf("tu%030d", t)
		add(event.Event{Type: event.TypeInput, Input: &event.Input{
			ID: input, Text: "fix the test", Mode: event.Queue,
		}})
		add(event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: turn}})
		add(event.Event{Type: event.TypeMessage, Message: &event.Message{
			Message: llm.Message{Role: llm.User, Text: "fix the test"}, Input: input,
		}})
		add(event.Event{Type: event.TypeMessage, Message: &event.Message{
			Message: llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{{
				ID: "c1", Name: "shell", Arguments: json.RawMessage(`{"command":"go test"}`),
			}}},
		}})
		add(event.Event{Type: event.TypeMessage, Message: &event.Message{
			Message: llm.Message{
				Role:       llm.Tool,
				ToolCallID: "c1",
				Text:       strings.Repeat("ok\n", 300),
			},
		}})
		add(event.Event{Type: event.TypeMessage, Message: &event.Message{
			Message: llm.Message{Role: llm.Assistant, Text: "Fixed."},
		}})
		add(
			event.Event{
				Type:    event.TypeTurnEnd,
				TurnEnd: &event.TurnEnd{ID: turn, Status: event.Done},
			},
		)
	}
	path := filepath.Join(dir, id+".jsonl")
	if err := os.WriteFile(path, []byte(lines.String()), 0o600); err != nil {
		b.Fatal(err)
	}
	return id
}

func benchServer(b *testing.B) (*session.Manager, *routine.Store, string) {
	b.Helper()
	dir := filepath.Join(b.TempDir(), "sessions")
	manager, err := session.NewManager(session.Deps{Dir: dir})
	if err != nil {
		b.Fatal(err)
	}
	b.Cleanup(func() { _ = manager.Shutdown() })
	return manager, routine.NewStore(b.TempDir()), dir
}

// BenchmarkList lists 300 sessions that are not loaded, a third of them
// labelled, with audits on.
func BenchmarkList(b *testing.B) {
	manager, results, dir := benchServer(b)
	cwd := b.TempDir()
	for i := range 300 {
		id := benchLog(b, dir, cwd, 5)
		if i%3 != 0 {
			continue
		}
		err := results.Put(context.Background(), routine.Result{
			Routine: routine.LabelName, Target: id, Marker: "1", Time: time.Now(),
			Data: json.RawMessage(`{"title":"fix the test","kind":"bug"}`),
		})
		if err != nil {
			b.Fatal(err)
		}
	}
	h := Handler(
		Config{Sessions: manager, Dir: b.TempDir(), Results: results, Audits: true},
		true,
		"",
	)
	b.ReportAllocs()
	for b.Loop() {
		if w := get(h, "/v1/sessions", ""); w.Code != http.StatusOK {
			b.Fatal(w.Code, w.Body.String())
		}
	}
}

// BenchmarkReplay streams a log of about 4000 events to a new watcher.
func BenchmarkReplay(b *testing.B) {
	manager, _, dir := benchServer(b)
	id := benchLog(b, dir, b.TempDir(), 600)
	s, err := manager.Get(id)
	if err != nil {
		b.Fatal(err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	b.ReportAllocs()
	for b.Loop() {
		sub, err := s.Subscribe(0, "")
		if err != nil {
			b.Fatal(err)
		}
		stream(ctx, newNDJSON(discard{httptest.NewRecorder()}), sub)
		sub.Close()
	}
}

// discard is a response writer that drops the body.
type discard struct{ *httptest.ResponseRecorder }

func (discard) Write(p []byte) (int, error) { return io.Discard.Write(p) }
