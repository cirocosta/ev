package session

import (
	"bytes"
	"context"
	"encoding/json"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

// a recorded screenshot uses the same host and blob callback as a browser tool,
// without launching a browser or requiring an installed browser executable.
func TestToolScreenshotSurvivesReplayAndCompaction(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	data := pngOf(t, 300, 200)
	attachment, err := (tool.Call{PutBlob: s.PutBlob}).PutBlob(data)
	if err != nil {
		t.Fatal(err)
	}
	attachment.Name = "Browser screenshot"
	turnID := event.NewID()
	s.mu.Lock()
	err = s.appendLocked(
		event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: turnID}},
	)
	s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	host := &turn{s: s}
	for _, message := range []llm.Message{
		{Role: llm.User, Text: "inspect this page"},
		{Role: llm.Assistant, ToolCalls: []llm.ToolCall{{ID: "shot", Name: "browser", Arguments: json.RawMessage(`{"action":"screenshot"}`)}}},
		{Role: llm.Tool, ToolCallID: "shot", Text: "page screenshot", Attachments: []llm.Attachment{attachment}},
		{Role: llm.Assistant, Text: strings.Repeat("page inspected ", 2000)},
	} {
		if err := host.Record(event.Message{Message: message}); err != nil {
			t.Fatal(err)
		}
	}
	s.mu.Lock()
	err = s.endTurnLocked(turnID, llm.Usage{}, nil)
	s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	id := s.Info().ID
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	other := newHarness(t,
		func(_ context.Context, request llm.Request, _ llm.Stream) (llm.Response, error) {
			assertScreenshotRequest(t, request, attachment, data)
			return llm.Response{}, llm.ErrContextLimit
		},
		func(_ context.Context, request llm.Request, _ llm.Stream) (llm.Response, error) {
			if len(request.Tools) != 0 ||
				!strings.Contains(
					request.Messages[0].Text,
					"[image Browser screenshot, 300x200]",
				) ||
				!strings.Contains(request.Messages[0].Text, "page screenshot") {
				t.Fatalf("summary input lost tool image attribution: %+v", request)
			}
			return llm.Response{
				Message: llm.Message{Role: llm.Assistant, Text: "inspected Browser screenshot"},
			}, nil
		}, say("done"))
	other.manager.deps.Dir = h.manager.deps.Dir
	resumed, err := other.manager.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	replay := subscribe(t, resumed)
	found := false
	for _, e := range replay.Replay {
		if e.Message != nil && e.Message.Role == llm.Tool {
			found = len(e.Message.Attachments) == 1 && e.Message.Attachments[0] == attachment
		}
	}
	if !found {
		t.Fatal("replayed events lost screenshot attachment")
	}
	replay.Replay = nil
	submit(t, resumed, "a", event.Queue, "continue")
	if end := await(t, replay, event.TypeTurnEnd); end.TurnEnd.Status != event.Done {
		t.Fatalf("turn: %+v", end.TurnEnd)
	}
	if got, err := resumed.Blob(attachment.Ref); err != nil || !bytes.Equal(got, data) {
		t.Fatalf("blob after compaction: %d bytes, %v", len(got), err)
	}
	if got := other.model.request(2).Messages[0].Text; !strings.Contains(
		got,
		"inspected Browser screenshot",
	) {
		t.Fatalf("retry summary=%q", got)
	}
}

func assertScreenshotRequest(t *testing.T, request llm.Request, want llm.Attachment, data []byte) {
	t.Helper()
	for _, message := range request.Messages {
		if message.Role != llm.Tool || message.ToolCallID != "shot" {
			continue
		}
		if len(message.Attachments) != 1 || message.Attachments[0] != want {
			t.Fatalf("tool image=%+v", message)
		}
		got, err := request.Blob(want.Ref)
		if err != nil || !bytes.Equal(got, data) {
			t.Fatalf("request blob=%d bytes, %v", len(got), err)
		}
		return
	}
	t.Fatal("model request lost screenshot tool result")
}
