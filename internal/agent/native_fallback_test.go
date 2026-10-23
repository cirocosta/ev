package agent

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func fallbackHost() *host {
	return &host{messages: []llm.Message{
		{Role: llm.User, Text: strings.Repeat("old", 2000)},
		{Role: llm.User, Text: strings.Repeat("r", 4000)},
	}}
}

// a rejected or malformed checkpoint would fail the same way on every
// resume, so the portable summary replaces it as a separate operation.
func TestCompactionNativeRejectionFallsBackToSummary(t *testing.T) {
	for _, tc := range []struct {
		name   string
		result llm.Response
		err    error
	}{
		{name: "rejected", err: errors.New("codex HTTP 400: compaction not supported")},
		{
			name:   "missing checkpoint",
			result: llm.Response{Message: llm.Message{Role: llm.Assistant, Text: "not a checkpoint"}},
		},
	} {
		t.Run(tc.name, func(t *testing.T) {
			p := &nativeProvider{
				scripted: scripted{
					answers: []func(llm.Request) (llm.Response, error){text("summary")},
				},
				result: tc.result,
				err:    tc.err,
			}
			h := fallbackHost()
			h.messages = append([]llm.Message{{
				Role: llm.User, Text: event.MemoryHeader + " stale memory",
			}}, h.messages...)
			wantTranscript := transcript(h.messages[:len(h.messages)-1])
			l := loop(p)
			l.Window = 20000
			if err := l.compact(t.Context(), h, new(llm.Usage), true); err != nil {
				t.Fatal(err)
			}
			if len(p.compactions) != 1 || len(p.requests) != 1 || len(h.compacts) != 1 ||
				h.compacts[0].Summary != "summary" || h.compacts[0].Replay != nil {
				t.Fatalf("native=%d summaries=%d compacts=%+v",
					len(p.compactions), len(p.requests), h.compacts)
			}
			if request := p.requests[0]; request.Instructions != summaryInstructions ||
				len(request.Messages) != 1 || request.Messages[0].Role != llm.User ||
				request.Messages[0].Text != wantTranscript ||
				strings.Contains(request.Messages[0].Text, "stale memory") {
				t.Fatalf("portable summary request = %+v", request)
			}
			var got []string
			for _, a := range h.attempts {
				got = append(got, fmt.Sprintf("%d %s %s", a.Attempt, a.Phase, a.Implementation))
			}
			want := []string{
				"1 started native", "1 finished native", "1 started summary", "1 finished summary",
			}
			if !reflect.DeepEqual(got, want) || h.attempts[1].Error == "" ||
				!h.attempts[1].RetryAt.IsZero() ||
				!h.attempts[2].Started.After(h.attempts[0].Started) {
				t.Fatalf("attempts=%q %+v", got, h.attempts)
			}
			if call := h.compacts[0].Call; call == nil || call.Retries != 1 ||
				call.Start != h.attempts[0].Started {
				t.Fatalf("call=%+v", call)
			}
		})
	}
}

// an outage is transient: the session pauses and Resume asks Codex again.
func TestCompactionNativeOutagePausesWithoutSummary(t *testing.T) {
	old := compactBackoff
	compactBackoff = time.Millisecond
	t.Cleanup(func() { compactBackoff = old })
	p := &nativeProvider{err: context.DeadlineExceeded}
	h := fallbackHost()
	original := append([]llm.Message(nil), h.messages...)
	l := loop(p)
	l.Window = 20000
	err := l.compact(t.Context(), h, new(llm.Usage), true)
	if !errors.Is(err, ErrCompaction) || len(p.compactions) != compactAttempts ||
		len(p.requests) != 0 || len(h.compacts) != 0 || !reflect.DeepEqual(original, h.messages) {
		t.Fatalf("err=%v native=%d summaries=%d commits=%d",
			err, len(p.compactions), len(p.requests), len(h.compacts))
	}
}

// the whole log after a model switch can exceed what one request takes.
func TestCompactionOversizedPrefixUsesSummary(t *testing.T) {
	p := &nativeProvider{
		scripted: scripted{answers: []func(llm.Request) (llm.Response, error){text("summary")}},
		result: llm.Response{
			Message: llm.Message{Role: llm.Assistant, Replay: nativeCheckpoint()},
		},
	}
	h := &host{messages: []llm.Message{
		{Role: llm.User, Text: strings.Repeat("old", 30000)},
		{Role: llm.User, Text: strings.Repeat("r", 4000)},
	}}
	l := loop(p)
	l.Window = 20000
	if err := l.compact(t.Context(), h, new(llm.Usage), true); err != nil {
		t.Fatal(err)
	}
	if len(p.compactions) != 0 || len(p.requests) != 1 || h.compacts[0].Summary != "summary" ||
		h.attempts[0].Implementation != "summary" {
		t.Fatalf("native=%d summaries=%d compacts=%+v attempts=%+v",
			len(p.compactions), len(p.requests), h.compacts, h.attempts)
	}
}

// reasoning models return their reasoning as replay with the summary; the
// portable summary keeps only the text.
func TestCompactionSummaryDropsReasoningReplay(t *testing.T) {
	p := &scripted{answers: []func(llm.Request) (llm.Response, error){
		func(llm.Request) (llm.Response, error) {
			return llm.Response{Message: llm.Message{
				Role: llm.Assistant, Text: "summary",
				Replay: &llm.Replay{
					Provider: llm.RouterName, Model: "scripted",
					Items: []json.RawMessage{json.RawMessage(`{"reasoning":"r"}`)},
				},
			}}, nil
		},
	}}
	h := fallbackHost()
	l := loop(p)
	l.Window = 20000
	if err := l.compact(t.Context(), h, new(llm.Usage), true); err != nil {
		t.Fatal(err)
	}
	if len(h.compacts) != 1 || h.compacts[0].Summary != "summary" || h.compacts[0].Replay != nil {
		t.Fatalf("compacts=%+v", h.compacts)
	}
}
