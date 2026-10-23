package event

import (
	"encoding/json"
	"reflect"
	"testing"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

func nativeCompactEvent(t *testing.T, payload string) Event {
	t.Helper()
	var e Event
	if err := json.Unmarshal([]byte(`{"type":"compact","compact":`+payload+`}`), &e); err != nil {
		t.Fatal(err)
	}
	return e
}

const nativeCheckpoint = `{"start":2,"replay":{"provider":"codex","model":"model","items":[{"type":"compaction","encrypted_content":"cipher","extra":true}]}}`

func nativeHistory() []Event {
	return []Event{
		{Type: TypeSession, Session: &Session{ID: NewID(), Settings: Settings{Model: "model"}}},
		{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}},
		{Type: TypeMessage, Message: &Message{Message: llm.Message{Role: llm.User, Text: "first"}}},
		{
			Type:    TypeMessage,
			Message: &Message{Message: llm.Message{Role: llm.Assistant, Text: "second"}},
		},
		{Type: TypeMessage, Message: &Message{Message: llm.Message{Role: llm.User, Text: "tail"}}},
	}
}

func TestNativeCompactionProjectionAndReload(t *testing.T) {
	events := append(nativeHistory(), nativeCompactEvent(t, nativeCheckpoint))
	s := fold(t, events...)
	got := s.Conversation()
	if len(got) != 2 || got[0].Role != llm.Assistant || got[0].Replay == nil || got[0].Text != "" ||
		got[1].Text != "tail" {
		t.Fatalf("native projection: %+v", got)
	}
	data, err := json.Marshal(s.Compact)
	if err != nil {
		t.Fatal(err)
	}
	var fields map[string]json.RawMessage
	if err = json.Unmarshal(data, &fields); err != nil {
		t.Fatal(err)
	}
	if fields["replay"] == nil {
		t.Fatalf("lost replay: %s", data)
	}
	for _, change := range []Change{{Provider: "claude"}, {Provider: "codex", Model: "other"}, {Model: "model"}, {Provider: "ai-model-router"}, {Provider: "codex"}} {
		e := Event{Seq: s.LastSeq + 1, Type: TypeSettings, Settings: &change}
		if err := s.Apply(e); err != nil {
			t.Fatal(err)
		}
		events = append(events, e)
		compatible := s.Session.Settings.Provider == "codex" && s.Session.Settings.Model == "model"
		got = s.Conversation()
		if compatible {
			if len(got) != 2 || got[0].Replay == nil {
				t.Fatalf("checkpoint not restored: %+v", got)
			}
		} else if len(got) != 3 || got[0].Text != "first" {
			t.Fatalf("history not reexpanded: %+v", got)
		}
	}
	// fold uses assigned sequences; persist the same complete log and replay it.
	for i := range events {
		events[i].Seq = uint64(i + 1)
	}
	data, err = json.Marshal(events)
	if err != nil {
		t.Fatal(err)
	}
	var loaded []Event
	if err = json.Unmarshal(data, &loaded); err != nil {
		t.Fatal(err)
	}
	restored := fold(t, loaded...)
	if !reflect.DeepEqual(s, restored) {
		t.Fatal("reload changed state")
	}
	if len(s.Messages) != 3 {
		t.Fatal("compaction discarded original history")
	}
}

func TestCompactionCanReplaceReexpandedPrefix(t *testing.T) {
	s := fold(t, append(nativeHistory(), nativeCompactEvent(t, nativeCheckpoint))...)
	for _, e := range []Event{
		{Type: TypeSettings, Settings: &Change{Provider: "claude"}},
		{Type: TypeCompact, Compact: &Compact{Start: 1, Summary: "portable"}},
	} {
		e.Seq = s.LastSeq + 1
		if err := s.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	got := s.Conversation()
	if len(got) != 3 || got[0].Text != "Summary of the earlier conversation:\nportable" ||
		got[1].Text != "second" {
		t.Fatalf("portable projection: %+v", got)
	}
}

func TestNativeCompactionSummaryAlias(t *testing.T) {
	e := nativeCompactEvent(
		t,
		`{"start":2,"replay":{"provider":"codex","model":"model","items":[{"type":"compaction_summary","encrypted_content":"cipher"}]}}`,
	)
	s := fold(t, append(nativeHistory(), e)...)
	if got := s.Conversation(); len(got) != 2 || got[0].Replay == nil {
		t.Fatalf("conversation = %+v", got)
	}
}

func TestMalformedNativeCompaction(t *testing.T) {
	for _, payload := range []string{
		`{"start":-1}`, `{"start":4}`,
		`{"start":1,"summary":"both","replay":{"provider":"codex","model":"model","items":[{"type":"compaction","encrypted_content":"cipher"}]}}`,
		`{"replay":{"provider":"claude","model":"model","items":[{"type":"compaction","encrypted_content":"cipher"}]}}`,
		`{"replay":{"model":"model","items":[{"type":"compaction","encrypted_content":"cipher"}]}}`,
		`{"replay":{"provider":"codex","items":[{"type":"compaction","encrypted_content":"cipher"}]}}`,
		`{"replay":{"provider":"codex","model":"model","items":[]}}`,
		`{"replay":{"provider":"codex","model":"model","items":[{"type":"compaction","encrypted_content":"cipher"},{"type":"compaction","encrypted_content":"cipher"}]}}`,
		`{"replay":{"provider":"codex","model":"model","items":[{"type":"reasoning","encrypted_content":"cipher"}]}}`,
		`{"replay":{"provider":"codex","model":"model","items":[{"type":"compaction","encrypted_content":" "}]}}`,
		`{"replay":{"provider":"codex","model":"model","items":[null]}}`,
	} {
		t.Run(payload, func(t *testing.T) {
			s := fold(t, nativeHistory()...)
			before := s.LastSeq
			e := nativeCompactEvent(t, payload)
			e.Seq = before + 1
			if err := s.Apply(e); err == nil {
				t.Fatal("accepted malformed compaction")
			}
			if s.LastSeq != before || s.Compact.Start != 0 {
				t.Fatal("rejected event changed state")
			}
		})
	}
}

func TestNativeCompactionForkIndependent(t *testing.T) {
	source := append(
		nativeHistory(),
		nativeCompactEvent(t, nativeCheckpoint),
		Event{
			Type:    TypeMessage,
			Message: &Message{Message: llm.Message{Role: llm.Assistant, Text: "after"}},
		},
	)
	for i := range source {
		source[i].Seq = uint64(i + 1)
	}
	out, err := ForkEvents(source, NewID(), uint64(len(source)))
	if err != nil {
		t.Fatal(err)
	}
	s := fold(t, out...)
	if len(s.Conversation()) != 3 || s.Conversation()[0].Replay == nil {
		t.Fatal("fork lost checkpoint")
	}
	data, _ := json.Marshal(out[5].Compact)
	var payload map[string]json.RawMessage
	_ = json.Unmarshal(data, &payload)
	if payload["replay"] == nil {
		t.Fatal("fork lost native replay")
	}
	// mutating the fork's opaque bytes must not change the source event.
	s.Conversation()[0].Replay.Items[0][0] = ' '
	data, _ = json.Marshal(source[5])
	if !json.Valid(data) {
		t.Fatal("fork aliased source replay")
	}
	original := fold(t, source...)
	if original.Conversation()[0].Replay.Items[0][0] != '{' {
		t.Fatal("fork aliased source replay")
	}
}

func TestCompactionBoundaryCompatibility(t *testing.T) {
	for _, boundary := range []int{0, 3} {
		s := fold(t, nativeHistory()...)
		e := nativeCompactEvent(t, nativeCheckpoint)
		e.Compact.Start = boundary
		e.Seq = s.LastSeq + 1
		if err := s.Apply(e); err != nil {
			t.Fatal(err)
		}
		if got := len(s.Conversation()); got != 1+3-boundary {
			t.Fatalf("boundary %d: %d messages", boundary, got)
		}
		// legacy empty checkpoints remain readable, including a cleared boundary.
		if err := s.Apply(
			Event{Seq: s.LastSeq + 1, Type: TypeCompact, Compact: &Compact{}},
		); err != nil {
			t.Fatal(err)
		}
		if len(s.Conversation()) != 3 {
			t.Fatal("legacy checkpoint changed history")
		}
	}
}

func TestNativeCompactionAttemptReload(t *testing.T) {
	attempt := compactAttemptFixture()
	attempt.Implementation, attempt.Phase = "native", "finished"
	events := append(nativeHistory(),
		Event{Type: TypeCompactAttempt, CompactAttempt: &attempt},
		nativeCompactEvent(t, nativeCheckpoint),
		Event{Type: TypeTurnEnd, TurnEnd: &TurnEnd{ID: "turn", Status: Done}},
	)
	data, err := json.Marshal(events)
	if err != nil {
		t.Fatal(err)
	}
	var loaded []Event
	if err := json.Unmarshal(data, &loaded); err != nil {
		t.Fatal(err)
	}
	s := fold(t, loaded...)
	if !reflect.DeepEqual(loaded[5].CompactAttempt, &attempt) || s.Compact.Replay == nil {
		t.Fatalf("lost native attempt or checkpoint: %+v", loaded)
	}
}
