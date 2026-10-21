package agent

import (
	"context"
	"encoding/json"
	"errors"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

type nativeProvider struct {
	scripted
	compactions []llm.Request
	result      llm.Response
	err         error
}

func (p *nativeProvider) Compact(_ context.Context, r llm.Request) (llm.Response, error) {
	p.compactions = append(p.compactions, r)
	return p.result, p.err
}

func nativeCheckpoint() *llm.Replay {
	return &llm.Replay{
		Provider: "codex",
		Model:    "scripted",
		Items: []json.RawMessage{
			json.RawMessage(`{"type":"compaction","encrypted_content":"checkpoint"}`),
		},
	}
}

func TestCompactionUsesNativeStructuredPrefix(t *testing.T) {
	checkpoint := nativeCheckpoint()
	p := &nativeProvider{
		result: llm.Response{Message: llm.Message{Role: llm.Assistant, Replay: checkpoint}},
	}
	previous := nativeCheckpoint()
	image := llm.Attachment{Ref: "image", Mime: "image/png", Width: 1, Height: 1}
	h := &host{messages: []llm.Message{
		{Role: llm.Assistant, Replay: previous},
		{Role: llm.User, Text: event.MemoryHeader + " stale fact"},
		{Role: llm.User, Text: strings.Repeat("old", 2000), Attachments: []llm.Attachment{image}},
		{
			Role: llm.Assistant,
			ToolCalls: []llm.ToolCall{
				{ID: "a", Name: "shell", Arguments: json.RawMessage(`{}`)},
				{ID: "b", Name: "shell", Arguments: json.RawMessage(`{}`)},
			},
		},
		{Role: llm.Tool, ToolCallID: "a", Text: "first result"},
		{Role: llm.Tool, ToolCallID: "b", Text: strings.Repeat("r", 4000)},
	}}
	original := append([]llm.Message(nil), h.messages...)
	l := loop(p)
	l.Window = 20000
	if err := l.compact(t.Context(), h, new(llm.Usage), true); err != nil {
		t.Fatal(err)
	}
	if len(p.requests) != 0 || len(p.compactions) != 1 || len(h.compacts) != 1 {
		t.Fatalf(
			"normal=%d native=%d commits=%d",
			len(p.requests),
			len(p.compactions),
			len(h.compacts),
		)
	}
	request := p.compactions[0]
	if !reflect.DeepEqual(request.Messages, []llm.Message{original[0], original[2]}) ||
		!request.SingleAttempt ||
		len(request.Tools) == 0 {
		t.Fatalf("native request = %+v", request)
	}
	if h.compacts[0].Summary != "" || !reflect.DeepEqual(h.compacts[0].Replay, checkpoint) {
		t.Fatalf("compact=%+v", h.compacts[0])
	}
	if !reflect.DeepEqual(h.messages[1:], original[3:]) || h.messages[0].Replay == nil {
		t.Fatalf("retained=%+v", h.messages)
	}
	// a second compaction must send only the previous checkpoint, not a prose rendering.
	h.messages = append(
		h.messages,
		llm.Message{Role: llm.User, Text: strings.Repeat("recent", 600)},
	)
	if err := l.compact(t.Context(), h, new(llm.Usage), true); err != nil {
		t.Fatal(err)
	}
	if got := p.compactions[1].Messages; len(got) != 4 || got[0].Replay == nil ||
		got[1].ToolCalls[0].ID != "a" ||
		got[3].ToolCallID != "b" {
		t.Fatalf("second prefix=%+v", got)
	}
}

// a journal failure stops compaction without a summary fallback; rejected
// checkpoints fall back, see TestCompactionNativeRejectionFallsBackToSummary.
func TestCompactionNativeFailureDoesNotSummarizeOrCommit(t *testing.T) {
	for _, tc := range []struct {
		name   string
		result llm.Response
		err    error
	}{
		{name: "journal", err: &summaryRecordError{errors.New("disk full")}},
		{name: "canceled", err: context.Canceled},
	} {
		t.Run(tc.name, func(t *testing.T) {
			p := &nativeProvider{result: tc.result, err: tc.err}
			h := &host{
				messages: []llm.Message{
					{Role: llm.User, Text: strings.Repeat("old", 2000)},
					{Role: llm.User, Text: strings.Repeat("r", 4000)},
				},
			}
			original := append([]llm.Message(nil), h.messages...)
			l := loop(p)
			l.Window = 20000
			err := l.compact(t.Context(), h, new(llm.Usage), true)
			if len(h.attempts) != 2 || h.attempts[1].Implementation != "native" ||
				h.attempts[1].Phase != "finished" || h.attempts[1].Error == "" {
				t.Fatalf("native attempt diagnostics=%+v", h.attempts)
			}
			if !errors.Is(err, ErrCompaction) || len(p.requests) != 0 || len(h.compacts) != 0 ||
				!reflect.DeepEqual(original, h.messages) {
				t.Fatalf("err=%v normal=%d commits=%d", err, len(p.requests), len(h.compacts))
			}
		})
	}
}

type progressHost struct {
	host
	progress []event.CompactionProgress
}

func (h *progressHost) Compaction(p event.CompactionProgress) { h.progress = append(h.progress, p) }

func TestCompactionDeadlineDuringBackoff(t *testing.T) {
	old, back := compactTimeout, compactBackoff
	compactTimeout = 5 * time.Millisecond
	compactBackoff = time.Second
	t.Cleanup(func() { compactTimeout = old; compactBackoff = back })
	p := &scripted{
		answers: []func(llm.Request) (llm.Response, error){
			fail(context.DeadlineExceeded),
			text("must not run"),
		},
	}
	h := &progressHost{}
	_, err := loop(
		p,
	).summarize(t.Context(), h, new(llm.Usage), compaction{request: llm.Request{SingleAttempt: true}}, time.Now())
	if !errors.Is(err, ErrCompaction) || !errors.Is(err, context.DeadlineExceeded) ||
		len(p.requests) != 1 {
		t.Fatalf("err=%v requests=%d", err, len(p.requests))
	}
	final := h.progress[len(h.progress)-1]
	if final.Phase != "failed" || final.Implementation != "summary" || final.Error == "" {
		t.Fatalf("progress=%+v", h.progress)
	}
}
