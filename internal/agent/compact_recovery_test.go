package agent

import (
	"context"
	"errors"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestCompactionRetriesTransientFailure(t *testing.T) {
	p := &scripted{
		answers: []func(llm.Request) (llm.Response, error){
			fail(context.DeadlineExceeded),
			text("summary"),
		},
	}
	h := &host{
		messages: []llm.Message{
			{Role: llm.User, Text: strings.Repeat("old", 2000)},
			{Role: llm.User, Text: strings.Repeat("r", 200)},
		},
	}
	l := loop(p)
	l.Window = 1000
	if err := l.compact(t.Context(), h, new(llm.Usage), true); err != nil {
		t.Fatal(err)
	}
	if len(p.requests) != 2 || len(h.compacts) != 1 {
		t.Fatalf("requests=%d commits=%d", len(p.requests), len(h.compacts))
	}
}

func TestCompactionRetryBudget(t *testing.T) {
	old := compactBackoff
	compactBackoff = time.Millisecond
	t.Cleanup(func() { compactBackoff = old })
	p := &scripted{
		answers: []func(llm.Request) (llm.Response, error){
			fail(context.DeadlineExceeded),
			fail(context.DeadlineExceeded),
			fail(context.DeadlineExceeded),
			fail(context.DeadlineExceeded),
			text("must not reach"),
		},
	}
	h := &host{}
	_, err := loop(
		p,
	).summarize(t.Context(), h, new(llm.Usage), compaction{request: llm.Request{SingleAttempt: true}}, time.Now())
	if !errors.Is(err, ErrCompaction) || len(p.requests) != 4 || len(h.compacts) != 0 {
		t.Fatalf("error=%v requests=%d commits=%d", err, len(p.requests), len(h.compacts))
	}
}

func TestCompactionPermanentAndCancellation(t *testing.T) {
	for _, tc := range []struct {
		name   string
		cause  error
		cancel bool
		want   int
	}{{"permanent", errors.New("invalid credentials"), false, 1}, {"canceled", context.Canceled, true, 0}} {
		t.Run(tc.name, func(t *testing.T) {
			p := &scripted{answers: []func(llm.Request) (llm.Response, error){fail(tc.cause)}}
			ctx, cancel := context.WithCancel(t.Context())
			defer cancel()
			if tc.cancel {
				cancel()
			}
			_, err := loop(
				p,
			).summarize(ctx, &host{}, new(llm.Usage), compaction{request: llm.Request{}}, time.Now())
			if err == nil || len(p.requests) != tc.want {
				t.Fatalf("err=%v calls=%d", err, len(p.requests))
			}
		})
	}
}

type deadlineProvider struct{ calls int }

func (p *deadlineProvider) Model() string { return "deadline" }

func (p *deadlineProvider) Complete(
	ctx context.Context,
	_ llm.Request,
	_ llm.Stream,
) (llm.Response, error) {
	p.calls++
	<-ctx.Done()
	return llm.Response{Usage: llm.Usage{InputTokens: 1}}, ctx.Err()
}

func TestCompactionOperationTimeout(t *testing.T) {
	old, back := compactTimeout, compactBackoff
	compactTimeout = time.Millisecond
	compactBackoff = time.Millisecond
	t.Cleanup(func() { compactTimeout = old; compactBackoff = back })
	p := &deadlineProvider{}
	usage := new(llm.Usage)
	_, err := loop(
		p,
	).summarize(t.Context(), &host{}, usage, compaction{request: llm.Request{}}, time.Now())
	if !errors.Is(err, ErrCompaction) || !errors.Is(err, context.DeadlineExceeded) ||
		p.calls != 1 ||
		usage.InputTokens != 1 {
		t.Fatalf("err=%v calls=%d usage=%+v", err, p.calls, usage)
	}
}

func TestCompactionInvalidSummaryPreservesHistory(t *testing.T) {
	p := &scripted{answers: []func(llm.Request) (llm.Response, error){text("  ")}}
	h := &host{
		messages: []llm.Message{
			{Role: llm.User, Text: strings.Repeat("old", 2000)},
			{Role: llm.User, Text: strings.Repeat("r", 200)},
		},
	}
	l := loop(p)
	l.Window = 1000
	err := l.compact(t.Context(), h, new(llm.Usage), true)
	if !errors.Is(err, ErrCompaction) || len(h.compacts) != 0 || len(h.messages) != 2 {
		t.Fatalf("err=%v commits=%d messages=%d", err, len(h.compacts), len(h.messages))
	}
}

type cancelRetryHost struct {
	host
	cancel context.CancelFunc
}

func (h *cancelRetryHost) Compaction(p event.CompactionProgress) {
	if p.Phase == "retrying" {
		h.cancel()
	}
}

func TestCompactionCancellationDuringBackoff(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	h := &cancelRetryHost{cancel: cancel}
	p := &scripted{
		answers: []func(llm.Request) (llm.Response, error){
			fail(context.DeadlineExceeded),
			text("must not run"),
		},
	}
	_, err := loop(
		p,
	).summarize(ctx, h, new(llm.Usage), compaction{request: llm.Request{}}, time.Now())
	if !errors.Is(err, context.Canceled) || len(p.requests) != 1 {
		t.Fatalf("err=%v requests=%d", err, len(p.requests))
	}
}

func TestCompactionCallIncludesOuterRetries(t *testing.T) {
	old := compactBackoff
	compactBackoff = time.Millisecond
	t.Cleanup(func() { compactBackoff = old })
	p := &scripted{answers: []func(llm.Request) (llm.Response, error){
		func(llm.Request) (llm.Response, error) {
			return llm.Response{
				Usage: llm.Usage{InputTokens: 7, OutputTokens: 2},
			}, context.DeadlineExceeded
		},
		func(llm.Request) (llm.Response, error) {
			return llm.Response{
				Message: llm.Message{Role: llm.Assistant, Text: "summary"},
				Usage:   llm.Usage{InputTokens: 11, OutputTokens: 3},
			}, nil
		},
	}}
	h := &host{messages: []llm.Message{
		{Role: llm.User, Text: strings.Repeat("old", 2000)},
		{Role: llm.User, Text: strings.Repeat("r", 200)},
	}}
	l := loop(p)
	l.Window = 1000
	var usage llm.Usage
	if err := l.compact(t.Context(), h, &usage, true); err != nil {
		t.Fatal(err)
	}
	call := h.compacts[0].Call
	if call.Retries != 1 || call.RetryWaitMS < 1 || call.Usage != usage || usage.InputTokens != 18 {
		t.Fatalf("call=%+v turn usage=%+v", call, usage)
	}
}
