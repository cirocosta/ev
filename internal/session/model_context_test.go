package session

import (
	"encoding/json"
	"os"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

func TestCapturedContextMatchesActualNativeRequestAndExcludesLaterAnswer(t *testing.T) {
	h := newHarness(t, call("session_context", `{"section":"overview"}`), say("later answer"))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "human", event.Queue, "inspect your harness")
	await(t, sub, event.TypeTurnEnd)
	state := s.snapshot()
	manifest := state.ModelContext
	request := h.model.request(1)
	if manifest == nil || manifest.Instructions == nil ||
		*manifest.Instructions != request.Instructions ||
		manifest.Tools == nil ||
		jsonDigest(*manifest.Tools) != jsonDigest(request.Tools) ||
		manifest.MessageCount != len(request.Messages) {
		t.Fatalf("manifest differs from provider request: %+v", manifest)
	}
	want := jsonDigest(struct {
		Instructions string
		Messages     []llm.Message
		Tools        []llm.ToolSpec
	}{request.Instructions, request.Messages, request.Tools})
	if manifest.Digest != want {
		t.Fatal("not the exact provider-bound request digest")
	}
	page, err := s.inspectContext(tool.SessionRequest{Section: "messages", Limit: 20})
	if err != nil {
		t.Fatal(err)
	}
	data, _ := json.Marshal(page)
	if strings.Contains(string(data), "later answer") ||
		!strings.Contains(string(data), "inspect your harness") {
		t.Fatalf("captured context included later arrivals: %s", data)
	}
	var snapshots int
	for _, e := range s.events {
		if e.ModelContext != nil && e.ModelContext.Instructions != nil {
			snapshots++
		}
	}
	if snapshots != 1 {
		t.Fatalf("unchanged instruction body copied %d times", snapshots)
	}
	if !strings.Contains(request.Instructions, "inside ev") ||
		!strings.Contains(request.Instructions, s.Info().ID) {
		t.Fatal("missing harness identity")
	}
	// Replay hydrates exactly the same shared snapshot without provider calls.
	var replay event.State
	for _, e := range s.events {
		if err := replay.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	if replay.ModelContext.Instructions == nil ||
		*replay.ModelContext.Instructions != request.Instructions {
		t.Fatal("context lost on replay")
	}
}

func TestCapturedContextAfterCompactionKeepsOriginsAndOpaqueReplayPrivate(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	ctx := peerTurn(t, s)
	call := tool.CallFrom(ctx)
	s.mu.Lock()
	for _, m := range []event.Message{
		{Message: llm.Message{Role: llm.User, Text: "old"}},
		{Message: llm.Message{Role: llm.User, Text: "[ev memory] remembered"}, Memory: &event.Recall{Facts: []event.Fact{{ID: "memory-id"}}}},
		{Message: llm.Message{Role: llm.User, Text: "skill body"}, Skill: "/skill/SKILL.md"},
	} {
		if err := s.appendLocked(event.Event{Type: event.TypeMessage, Message: &m}); err != nil {
			t.Fatal(err)
		}
	}
	if err := s.appendLocked(
		event.Event{
			Type:    event.TypeCompact,
			Compact: &event.Compact{Start: 1, Summary: "old was summarized"},
		},
	); err != nil {
		t.Fatal(err)
	}
	s.mu.Unlock()
	host := &turn{s: s, id: call.Turn}
	request := llm.Request{
		Instructions: "Instructions from /fixture/AGENTS.md:\nbe precise",
		Messages:     host.Conversation(),
		Tools:        s.tools.Specs(),
	}
	if err := host.captureContext(request); err != nil {
		t.Fatal(err)
	}
	m := s.snapshot().ModelContext
	if m.Compacted != 1 || len(m.Messages) != 3 || m.Messages[0].Text == nil ||
		m.Messages[1].Origin != "memory" ||
		m.Messages[1].Memory[0] != "memory-id" ||
		m.Messages[2].Origin != "skill" ||
		len(m.InstructionLabels) != 1 {
		t.Fatalf("missing context provenance: %+v", m)
	}
	request.Messages = []llm.Message{
		{
			Role: llm.Assistant,
			Replay: &llm.Replay{
				Model: "fake",
				Items: []json.RawMessage{
					json.RawMessage(`{"encrypted_content":"private-checkpoint"}`),
				},
			},
		},
	}
	if err := host.captureContext(request); err != nil {
		t.Fatal(err)
	}
	out, err := s.inspectContext(tool.SessionRequest{Section: "messages"})
	if err != nil {
		t.Fatal(err)
	}
	data, _ := json.Marshal(out)
	if strings.Contains(string(data), "private-checkpoint") ||
		!strings.Contains(string(data), "opaque_replay") {
		t.Fatalf("opaque state leaked: %s", data)
	}
}

func TestContextInstructionPagesAreExactUTF8AndBounded(t *testing.T) {
	text := strings.Repeat("context 界\n", 5000)
	manifest := &event.ModelContext{
		Instructions:      &text,
		InstructionDigest: event.Digest([]byte(text)),
	}
	var joined strings.Builder
	var after uint64
	for {
		page, err := instructionPage(manifest, after)
		if err != nil {
			t.Fatal(err)
		}
		data, _ := json.Marshal(page)
		var out struct {
			Text string
			Next uint64 `json:"next_after"`
			More bool   `json:"has_more"`
		}
		if err := json.Unmarshal(data, &out); err != nil {
			t.Fatal(err)
		}
		if len(out.Text) > 16<<10 || out.Next <= after {
			t.Fatal("invalid context cursor")
		}
		joined.WriteString(out.Text)
		after = out.Next
		if !out.More {
			break
		}
	}
	if joined.String() != text {
		t.Fatal("instruction pagination changed content")
	}
}

func TestEvidenceRetryUsesFrozenExcerptAfterSourceDisappears(t *testing.T) {
	h := newHarness(t)
	parent := h.create(event.FullAccess)
	child := peerChild(t, h, parent, "worker")
	source := h.create(event.FullAccess)
	ctxSource := peerTurn(t, source)
	_ = ctxSource
	source.mu.Lock()
	err := source.appendLocked(
		event.Event{
			Type: event.TypeMessage,
			Message: &event.Message{
				Message: llm.Message{Role: llm.Assistant, Text: "retained result"},
			},
		},
	)
	source.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	read, err := h.manager.QuerySession(
		t.Context(),
		tool.SessionQuery{Action: "read", Target: event.SessionAddress{Session: source.Info().ID}},
	)
	if err != nil {
		t.Fatal(err)
	}
	ctx := peerTurn(t, parent)
	count := 0
	ctx = approvePeers(ctx, true, &count)
	r := tool.SessionRequest{
		Action:     "send",
		Recipients: []event.SessionAddress{{Session: child.Info().ID}},
		Key:        "frozen",
		Text:       "review",
		Evidence:   []event.EvidenceRef{read.Records[0].Ref},
	}
	if _, err := parent.sessionTool(ctx, r); err != nil {
		t.Fatal(err)
	}
	if count != 1 {
		t.Fatal("source evidence did not require approval")
	}
	// Simulate a source no longer available to the manager; the recipient's
	// accepted envelope, not a current source read, owns retry evidence.
	source.mu.Lock()
	_ = source.journal.close()
	source.mu.Unlock()
	h.manager.mu.Lock()
	delete(h.manager.sessions, source.Info().ID)
	h.manager.mu.Unlock()
	if err := os.Remove(h.manager.path(source.Info().ID)); err != nil {
		t.Fatal(err)
	}
	if _, err := parent.sessionTool(ctx, r); err != nil {
		t.Fatal(err)
	}
	if count != 1 || len(child.snapshot().Inbox) != 1 {
		t.Fatal("retry reread source or duplicated receipt")
	}
}

func TestContextGeneratedMessageAndToolPagesAlwaysAdvance(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	text := strings.Repeat("\x01", 4096)
	manifest := &event.ModelContext{
		Messages: []event.ContextMessage{{Text: &text, Role: llm.Assistant}},
	}
	messagePage, err := s.contextMessagePage(manifest, tool.SessionRequest{})
	if err != nil {
		t.Fatal(err)
	}
	toolPage := contextToolPage(
		[]llm.ToolSpec{
			{
				Name:        strings.Repeat("n", 30000),
				Description: text,
				Parameters:  json.RawMessage(`{}`),
			},
		},
		tool.SessionRequest{},
	)
	for _, page := range []any{messagePage, toolPage} {
		data, _ := json.Marshal(page)
		var cursor struct {
			Next uint64 `json:"next_after"`
		}
		if err := json.Unmarshal(data, &cursor); err != nil {
			t.Fatal(err)
		}
		if cursor.Next != 1 || len(data) > 32<<10 {
			t.Fatalf(
				"context page stalled or exceeded bounds: next=%d bytes=%d",
				cursor.Next,
				len(data),
			)
		}
	}
}

func TestContextControlCharactersFitEncodedPage(t *testing.T) {
	text := strings.Repeat("\x00", 20000)
	page, err := instructionPage(&event.ModelContext{Instructions: &text}, 0)
	if err != nil {
		t.Fatal(err)
	}
	data, _ := json.Marshal(page)
	if len(data) > 32<<10 {
		t.Fatalf("encoded instruction page is %d bytes", len(data))
	}
}

func TestPublicProjectionFitsEncodedBudget(t *testing.T) {
	var events []event.Event
	for i := range 20 {
		events = append(
			events,
			event.Event{
				Seq:  uint64(i + 1),
				Type: event.TypeMessage,
				Message: &event.Message{
					Message: llm.Message{Role: llm.Tool, Text: strings.Repeat("\x00", 4096)},
				},
			},
		)
	}
	records, next, more := projectRecords(
		events,
		0,
		20,
		event.SessionAddress{Session: event.NewID()},
	)
	data, _ := json.Marshal(records)
	if len(data) > 32<<10 || len(records) == 0 || next == 0 || !more {
		t.Fatalf(
			"invalid encoded page: %d bytes, %d records, next %d, more %v",
			len(data),
			len(records),
			next,
			more,
		)
	}
}
