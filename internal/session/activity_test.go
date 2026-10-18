package session

import (
	"bytes"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// timed numbers events and gives event i the time base+i minutes.
func timed(base time.Time, events ...event.Event) []event.Event {
	for i := range events {
		events[i].Seq, events[i].Time = uint64(i+1), base.Add(time.Duration(i)*time.Minute)
	}
	return events
}

func writeTimed(t *testing.T, path string, events []event.Event) {
	t.Helper()
	var data []byte
	for _, e := range events {
		line, err := encode(e)
		if err != nil {
			t.Fatal(err)
		}
		data = append(data, line...)
	}
	if err := os.WriteFile(path, data, 0o600); err != nil {
		t.Fatal(err)
	}
}

func sessionEvent(id, cwd string) event.Event {
	return event.Event{Type: event.TypeSession, Session: &event.Session{ID: id, Cwd: cwd}}
}

func turnStart(id string) event.Event {
	return event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: id}}
}

func callsTool(id, name string) event.Event {
	return event.Event{Type: event.TypeMessage, Message: &event.Message{Message: llm.Message{
		Role:      llm.Assistant,
		ToolCalls: []llm.ToolCall{{ID: id, Name: name, Arguments: []byte(`{}`)}},
	}}}
}

func toolResult(id string) event.Event {
	return event.Event{Type: event.TypeMessage, Message: &event.Message{
		Message: llm.Message{Role: llm.Tool, ToolCallID: id, Text: "ok"},
	}}
}

func check(t *testing.T, got []Span, want []Span) {
	t.Helper()
	if len(got) != len(want) {
		t.Fatalf("spans = %+v, want %+v", got, want)
	}
	for i := range want {
		g, w := got[i], want[i]
		if g.Kind != w.Kind || g.Name != w.Name || !g.Start.Equal(w.Start) || !g.End.Equal(w.End) {
			t.Fatalf("span %d = %+v, want %+v", i, g, w)
		}
	}
}

func TestSpansFollowTurnsToolsAndApprovals(t *testing.T) {
	base := time.Date(2026, 1, 2, 3, 0, 0, 0, time.UTC)
	at := func(minute int) time.Time { return base.Add(time.Duration(minute) * time.Minute) }
	events := timed(base,
		sessionEvent("s", "/"),
		turnStart("t1"),
		callsTool("c1", "shell"),
		event.Event{Type: event.TypeApproval, Approval: &event.Approval{ID: "a1", Tool: "shell"}},
		event.Event{Type: event.TypeDecision, Decision: &event.Decision{Approval: "a1"}},
		toolResult("c1"),
		event.Event{Type: event.TypeTurnEnd, TurnEnd: &event.TurnEnd{ID: "t1", Status: event.Done}},
		turnStart("t2"),
		callsTool("c2", "read"),
	)
	tr := newTracker(time.Time{})
	for _, e := range events {
		tr.add(e)
	}
	check(t, tr.spans, []Span{
		{Kind: SpanTurn, Start: at(1), End: at(6)},
		{Kind: SpanTool, Name: "shell", Start: at(2), End: at(5)},
		{Kind: SpanApproval, Name: "shell", Start: at(3), End: at(4)},
		{Kind: SpanTurn, Start: at(7)},
		{Kind: SpanTool, Name: "read", Start: at(8)},
	})
	// spans that ended by since are left out; open ones stay.
	check(t, within(tr.spans, at(5)), []Span{
		{Kind: SpanTurn, Start: at(1), End: at(6)},
		{Kind: SpanTurn, Start: at(7)},
		{Kind: SpanTool, Name: "read", Start: at(8)},
	})
}

// TestRecoveredTurnsEndWhenTheyWentQuiet loads logs that a stop left in a
// turn: their spans end at the last event before the stop, not at the
// recovery that the load writes, with or without open tool calls.
func TestRecoveredTurnsEndWhenTheyWentQuiet(t *testing.T) {
	h := newHarness(t)
	base := time.Now().Add(-30 * time.Minute)
	at := func(minute int) time.Time { return base.Add(time.Duration(minute) * time.Minute) }
	calling, thinking := event.NewID(), event.NewID()
	writeTimed(t, h.manager.path(calling), timed(base,
		sessionEvent(calling, h.dir), turnStart("t1"), callsTool("c1", "shell"),
	))
	writeTimed(t, h.manager.path(thinking), timed(base,
		sessionEvent(thinking, h.dir), turnStart("t1"),
	))
	for _, id := range []string{calling, thinking} {
		if _, err := h.manager.Get(id); err != nil {
			t.Fatal(err)
		}
	}
	all, err := h.manager.Activity(base)
	if err != nil {
		t.Fatal(err)
	}
	spans := map[string][]Span{}
	for _, a := range all {
		spans[a.ID] = a.Spans
	}
	check(t, spans[calling], []Span{
		{Kind: SpanTurn, Start: at(1), End: at(2)},
		{Kind: SpanTool, Name: "shell", Start: at(2), End: at(2)},
	})
	check(t, spans[thinking], []Span{{Kind: SpanTurn, Start: at(1), End: at(1)}})
}

// TestActivityReadsLogsWithoutLoading leaves an unloaded log as it is,
// ends its open spans at its last event, and skips logs older than since.
func TestActivityReadsLogsWithoutLoading(t *testing.T) {
	h := newHarness(t)
	base := time.Now().Add(-10 * time.Minute)
	at := func(minute int) time.Time { return base.Add(time.Duration(minute) * time.Minute) }
	open, old := event.NewID(), event.NewID()
	writeTimed(t, h.manager.path(open), timed(base,
		sessionEvent(open, h.dir), turnStart("t1"), callsTool("c1", "shell"),
	))
	writeTimed(t, h.manager.path(old), timed(base.Add(-3*time.Hour),
		sessionEvent(old, h.dir), turnStart("t1"),
	))
	stale := base.Add(-2 * time.Hour)
	if err := os.Chtimes(h.manager.path(old), stale, stale); err != nil {
		t.Fatal(err)
	}
	before, err := os.ReadFile(h.manager.path(open))
	if err != nil {
		t.Fatal(err)
	}
	for range 2 {
		all, err := h.manager.Activity(base.Add(-time.Hour))
		if err != nil {
			t.Fatal(err)
		}
		if len(all) != 1 || all[0].ID != open || all[0].Cwd != h.dir {
			t.Fatalf("activity = %+v", all)
		}
		check(t, all[0].Spans, []Span{
			{Kind: SpanTurn, Start: at(1), End: at(2)},
			{Kind: SpanTool, Name: "shell", Start: at(2), End: at(2)},
		})
	}
	after, err := os.ReadFile(filepath.Join(h.manager.deps.Dir, open+".jsonl"))
	if err != nil || !bytes.Equal(before, after) || len(h.manager.Loaded()) != 0 {
		t.Fatalf("the log changed or loaded: %v, loaded %d", err, len(h.manager.Loaded()))
	}
}
