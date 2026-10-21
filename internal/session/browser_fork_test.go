package session

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"os"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

func TestToolScreenshotSurvivesForkSourceDeletionAndRestart(t *testing.T) {
	h := newHarness(t)
	source := h.create(event.FullAccess)
	data := pngOf(t, 300, 200)
	attachment, err := (tool.Call{PutBlob: source.PutBlob}).PutBlob(data)
	if err != nil {
		t.Fatal(err)
	}
	attachment.Name = "Browser screenshot"
	seq := recordForkScreenshot(t, source, attachment)
	targetID := event.NewID()
	if _, err := h.manager.Fork(context.Background(), source.Info().ID, targetID, seq); err != nil {
		t.Fatal(err)
	}
	if err := source.Close(""); err != nil {
		t.Fatal(err)
	}
	if err := h.manager.Delete(context.Background(), source.Info().ID, false, false); err != nil {
		t.Fatal(err)
	}
	for _, path := range []string{
		h.manager.path(source.Info().ID),
		h.manager.blobDir(source.Info().ID),
	} {
		if _, err := os.Stat(path); !errors.Is(err, os.ErrNotExist) {
			t.Fatalf("source retained at %s: %v", path, err)
		}
	}
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}

	other := newHarness(t, say("done"))
	other.manager.deps.Dir = h.manager.deps.Dir
	fork, err := other.manager.Get(targetID)
	if err != nil {
		t.Fatal(err)
	}
	if got, err := fork.Blob(attachment.Ref); err != nil || !bytes.Equal(got, data) {
		t.Fatalf("fork screenshot after source deletion and restart: %d bytes, %v", len(got), err)
	}
	sub := subscribe(t, fork)
	sub.Replay = nil
	submit(t, fork, "a", event.Queue, "continue inspecting the screenshot")
	if end := await(t, sub, event.TypeTurnEnd); end.TurnEnd.Status != event.Done {
		t.Fatalf("fork turn: %+v", end.TurnEnd)
	}
	assertScreenshotRequest(t, other.model.request(0), attachment, data)
}

func recordForkScreenshot(t *testing.T, s *Session, attachment llm.Attachment) uint64 {
	t.Helper()
	turnID := event.NewID()
	s.mu.Lock()
	err := s.appendLocked(event.Event{
		Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: turnID},
	})
	s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	host := &turn{s: s}
	for _, message := range []llm.Message{
		{Role: llm.User, Text: "inspect this page"},
		{Role: llm.Assistant, ToolCalls: []llm.ToolCall{{ID: "shot", Name: "browser", Arguments: json.RawMessage(`{"action":"screenshot"}`)}}},
		{Role: llm.Tool, ToolCallID: "shot", Text: "page screenshot", Attachments: []llm.Attachment{attachment}},
	} {
		if err := host.Record(event.Message{Message: message}); err != nil {
			t.Fatal(err)
		}
	}
	s.mu.Lock()
	seq := s.events[len(s.events)-1].Seq
	err = s.endTurnLocked(turnID, llm.Usage{}, nil)
	s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	return seq
}
