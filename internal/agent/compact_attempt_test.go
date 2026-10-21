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

func shortCompactBackoff(t *testing.T) {
	t.Helper()
	old := compactBackoff
	compactBackoff = 2 * time.Millisecond
	t.Cleanup(func() { compactBackoff = old })
}

func compactAttemptHistory() []llm.Message {
	return []llm.Message{
		{Role: llm.User, Text: strings.Repeat("old", 2000)},
		{Role: llm.User, Text: strings.Repeat("r", 4000)},
	}
}

func TestCompactAttemptRecordsAndAggregateTiming(t *testing.T) {
	shortCompactBackoff(t)
	first := llm.Usage{InputTokens: 7, OutputTokens: 2}
	second := llm.Usage{InputTokens: 11, OutputTokens: 3}
	p := &scripted{answers: []func(llm.Request) (llm.Response, error){
		func(llm.Request) (llm.Response, error) {
			return llm.Response{Usage: first}, context.DeadlineExceeded
		},
		func(llm.Request) (llm.Response, error) {
			return llm.Response{
				Message: llm.Message{Role: llm.Assistant, Text: "summary"}, Usage: second,
				Stats: llm.Stats{FirstOutput: time.Millisecond},
			}, nil
		},
	}}
	h := &host{}
	started := time.Now().Add(-100 * time.Millisecond)
	var usage llm.Usage
	response, err := loop(
		p,
	).summarize(t.Context(), h, &usage, compaction{request: llm.Request{SingleAttempt: true}}, started)
	if err != nil {
		t.Fatal(err)
	}
	if len(p.requests) != 2 || len(h.attempts) != 4 {
		t.Fatalf("requests=%d attempts=%+v", len(p.requests), h.attempts)
	}
	for i, a := range h.attempts {
		phase := "started"
		if i%2 == 1 {
			phase = "finished"
		}
		if a.Attempt != i/2+1 || a.Phase != phase || !a.Started.Equal(started) ||
			a.TimeoutMS <= 0 || a.TimeoutMS > compactTimeout.Milliseconds() ||
			a.Implementation != "summary" {
			t.Fatalf("record %d: %+v", i, a)
		}
		if !p.requests[i/2].SingleAttempt {
			t.Fatal("summary request allowed provider retries")
		}
	}
	if h.attempts[2].TimeoutMS >= h.attempts[0].TimeoutMS {
		t.Fatalf("request budget did not shrink after backoff: %+v", h.attempts)
	}
	failed, succeeded := h.attempts[1], h.attempts[3]
	if failed.Error != context.DeadlineExceeded.Error() || failed.RetryAt.IsZero() ||
		failed.Call.Usage != first {
		t.Fatalf("failed attempt=%+v", failed)
	}
	if succeeded.Error != "" || !succeeded.RetryAt.IsZero() || succeeded.Call.Usage != second ||
		succeeded.Call.FirstOutputMS < 1 {
		t.Fatalf("successful attempt=%+v", succeeded)
	}
	wantUsage := first
	wantUsage.Add(second)
	wantOutput := succeeded.Call.Start.Sub(
		started,
	) + time.Duration(
		succeeded.Call.FirstOutputMS,
	)*time.Millisecond
	if response.Usage != wantUsage || usage != wantUsage ||
		response.Stats.FirstOutput < wantOutput || response.Stats.FirstOutput >= wantOutput+time.Millisecond ||
		response.Stats.Retries != 1 ||
		response.Stats.RetryWait < compactBackoff {
		t.Fatalf("response=%+v usage=%+v want first output=%s", response, usage, wantOutput)
	}
	if !failed.Call.Start.Equal(h.attempts[0].Call.Start) ||
		!succeeded.Call.Start.Equal(h.attempts[2].Call.Start) {
		t.Fatal("finished records do not retain their request start")
	}
}

func TestCompactAttemptTerminalOutcomes(t *testing.T) {
	shortCompactBackoff(t)
	permanent := errors.New("invalid credentials")
	for _, tc := range []struct {
		name     string
		response llm.Response
		cause    error
		attempts int
	}{
		{name: "exhausted", cause: context.DeadlineExceeded, attempts: compactAttempts},
		{name: "permanent", cause: permanent, attempts: 1},
		{name: "empty", response: llm.Response{Message: llm.Message{Text: " \n "}}, attempts: 1},
		{name: "tool call", response: llm.Response{Message: llm.Message{Text: "partial", ToolCalls: []llm.ToolCall{{Name: "unexpected"}}}}, attempts: 1},
	} {
		t.Run(tc.name, func(t *testing.T) {
			p := &scripted{}
			for range compactAttempts + 1 {
				p.answers = append(
					p.answers,
					func(llm.Request) (llm.Response, error) { return tc.response, tc.cause },
				)
			}
			h := &host{messages: compactAttemptHistory()}
			l := loop(p)
			l.Window = 1000
			err := l.compact(t.Context(), h, new(llm.Usage), true)
			if !errors.Is(err, ErrCompaction) || len(p.requests) != tc.attempts ||
				len(h.attempts) != 2*tc.attempts ||
				len(h.compacts) != 0 ||
				len(h.messages) != 2 {
				t.Fatalf(
					"err=%v requests=%d attempts=%+v commits=%d messages=%d",
					err,
					len(p.requests),
					h.attempts,
					len(h.compacts),
					len(h.messages),
				)
			}
			if tc.cause != nil && !errors.Is(err, tc.cause) {
				t.Fatalf("lost cause: %v", err)
			}
			for i := 1; i < len(h.attempts); i += 2 {
				a := h.attempts[i]
				if a.Phase != "finished" || a.Error == "" {
					t.Fatalf("missing terminal error: %+v", a)
				}
				wantRetry := i < len(h.attempts)-1
				if a.RetryAt.IsZero() == wantRetry {
					t.Fatalf("retry scheduling on record %d: %+v", i, a)
				}
			}
		})
	}
}

type compactJournalFailureHost struct {
	host
	phase string
	err   error
}

func (h *compactJournalFailureHost) CompactionAttempt(a event.CompactAttempt) error {
	if a.Phase == h.phase {
		return h.err
	}
	return h.host.CompactionAttempt(a)
}

func TestCompactAttemptJournalFailureStopsCompaction(t *testing.T) {
	for _, phase := range []string{"started", "finished"} {
		for _, providerErr := range []error{nil, context.DeadlineExceeded} {
			name := phase + "/success"
			if providerErr != nil {
				name = phase + "/provider error"
			}
			t.Run(name, func(t *testing.T) {
				// a transient journal error must not be mistaken for a provider retry.
				journalErr := context.DeadlineExceeded
				if providerErr != nil {
					journalErr = context.Canceled
				}
				h := &compactJournalFailureHost{
					host:  host{messages: compactAttemptHistory()},
					phase: phase,
					err:   journalErr,
				}
				p := &scripted{answers: []func(llm.Request) (llm.Response, error){
					func(llm.Request) (llm.Response, error) {
						return llm.Response{Message: llm.Message{Text: "summary"}}, providerErr
					},
					text("must not run"),
				}}
				l := loop(p)
				l.Window = 1000
				err := l.compact(t.Context(), h, new(llm.Usage), true)
				wantRequests := 1
				if phase == "started" {
					wantRequests = 0
				}
				if !errors.Is(err, ErrCompaction) || !errors.Is(err, journalErr) ||
					len(p.requests) != wantRequests ||
					len(h.compacts) != 0 ||
					len(h.messages) != 2 {
					t.Fatalf(
						"err=%v requests=%d commits=%d messages=%d",
						err,
						len(p.requests),
						len(h.compacts),
						len(h.messages),
					)
				}
				if phase == "finished" && providerErr != nil && !errors.Is(err, providerErr) {
					t.Fatalf("lost provider error: %v", err)
				}
			})
		}
	}
}

func TestCompactAttemptCancellationDuringRequest(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	p := &scripted{answers: []func(llm.Request) (llm.Response, error){
		func(llm.Request) (llm.Response, error) { cancel(); return llm.Response{}, context.Canceled },
	}}
	h := &host{}
	_, err := loop(
		p,
	).summarize(ctx, h, new(llm.Usage), compaction{request: llm.Request{}}, time.Now())
	if !errors.Is(err, context.Canceled) || len(p.requests) != 1 || len(h.attempts) != 2 {
		t.Fatalf("err=%v requests=%d records=%+v", err, len(p.requests), h.attempts)
	}
	a := h.attempts[1]
	if a.Phase != "finished" || a.Error != context.Canceled.Error() || !a.RetryAt.IsZero() {
		t.Fatalf("canceled outcome=%+v", a)
	}
}

func TestCompactAttemptBackoffCancellationKeepsScheduledRetry(t *testing.T) {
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
	if !errors.Is(err, context.Canceled) || len(p.requests) != 1 || len(h.attempts) != 2 {
		t.Fatalf("err=%v requests=%d records=%+v", err, len(p.requests), h.attempts)
	}
	a := h.attempts[1]
	if a.Phase != "finished" || a.Error != context.DeadlineExceeded.Error() || a.RetryAt.IsZero() {
		t.Fatalf("retry outcome=%+v", a)
	}
}

func TestCompactAttemptExplicitThreshold(t *testing.T) {
	for _, tc := range []struct {
		name      string
		threshold int
		force     bool
		want      int
	}{
		{"legacy trigger", 0, false, 1},
		{"explicit threshold defers", 100000, false, 0},
		{"forced ignores threshold", 100000, true, 1},
		{"explicit threshold triggers", 1, false, 1},
	} {
		t.Run(tc.name, func(t *testing.T) {
			p := &scripted{answers: []func(llm.Request) (llm.Response, error){text("summary")}}
			h := &host{messages: compactAttemptHistory()}
			l := loop(p)
			l.Window, l.CompactAt = 1000, tc.threshold
			if err := l.compact(t.Context(), h, new(llm.Usage), tc.force); err != nil {
				t.Fatal(err)
			}
			if len(p.requests) != tc.want || len(h.compacts) != tc.want ||
				len(h.attempts) != 2*tc.want {
				t.Fatalf(
					"requests=%d commits=%d records=%d",
					len(p.requests),
					len(h.compacts),
					len(h.attempts),
				)
			}
		})
	}
}

func TestCompactAttemptKeepsOutputFromFailedRequest(t *testing.T) {
	shortCompactBackoff(t)
	p := &scripted{answers: []func(llm.Request) (llm.Response, error){
		func(llm.Request) (llm.Response, error) {
			return llm.Response{
				Stats: llm.Stats{FirstOutput: time.Millisecond},
			}, context.DeadlineExceeded
		},
		func(llm.Request) (llm.Response, error) {
			return llm.Response{
				Message: llm.Message{Role: llm.Assistant, Text: "summary"},
				Stats:   llm.Stats{FirstOutput: 50 * time.Millisecond},
			}, nil
		},
	}}
	h := &host{}
	started := time.Now().Add(-100 * time.Millisecond)
	response, err := loop(
		p,
	).summarize(t.Context(), h, new(llm.Usage), compaction{request: llm.Request{SingleAttempt: true}}, started)
	if err != nil {
		t.Fatal(err)
	}
	first := h.attempts[1].Call
	want := first.Start.Sub(started) + time.Duration(first.FirstOutputMS)*time.Millisecond
	if response.Stats.FirstOutput < want || response.Stats.FirstOutput >= want+time.Millisecond {
		t.Fatalf(
			"first output=%s, failed request first output=%s",
			response.Stats.FirstOutput,
			want,
		)
	}
}

type interruptedNativeProvider struct {
	scripted
	interrupt func(context.Context)
	calls     int
}

func (p *interruptedNativeProvider) Compact(
	ctx context.Context,
	_ llm.Request,
) (llm.Response, error) {
	p.calls++
	p.interrupt(ctx)
	return llm.Response{}, ctx.Err()
}

type compactJournalProgressHost struct {
	compactJournalFailureHost
	progress []event.CompactionProgress
}

func (h *compactJournalProgressHost) Compaction(p event.CompactionProgress) {
	h.progress = append(h.progress, p)
}

func TestCompactAttemptFinishJournalFailureDuringInterruption(t *testing.T) {
	for _, tc := range []struct {
		name  string
		cause error
		phase string
	}{
		{name: "cancellation", cause: context.Canceled, phase: "canceled"},
		{name: "operation deadline", cause: context.DeadlineExceeded, phase: "failed"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			ctx, cancel := context.WithCancel(t.Context())
			defer cancel()
			interrupt := func(context.Context) { cancel() }
			if tc.cause == context.DeadlineExceeded {
				old := compactTimeout
				compactTimeout = 20 * time.Millisecond
				t.Cleanup(func() { compactTimeout = old })
				interrupt = func(ctx context.Context) { <-ctx.Done() }
			}
			journalErr := errors.New("finish journal disk failure")
			h := &compactJournalProgressHost{compactJournalFailureHost: compactJournalFailureHost{
				host: host{messages: compactAttemptHistory()}, phase: "finished", err: journalErr,
			}}
			p := &interruptedNativeProvider{interrupt: interrupt}
			l := loop(p)
			l.Window = 20000
			err := l.compact(ctx, h, new(llm.Usage), true)
			if !errors.Is(err, tc.cause) || !errors.Is(err, journalErr) {
				t.Errorf(
					"err=%v; want context cause %v and journal error %v",
					err,
					tc.cause,
					journalErr,
				)
			}
			if got, want := errors.Is(
				err,
				ErrCompaction,
			), tc.cause == context.DeadlineExceeded; got != want {
				t.Errorf("ErrCompaction classification=%v, want %v: %v", got, want, err)
			}
			if p.calls != 1 || len(h.compacts) != 0 || len(h.messages) != 2 {
				t.Errorf(
					"calls=%d commits=%d messages=%d",
					p.calls,
					len(h.compacts),
					len(h.messages),
				)
			}
			if len(h.progress) == 0 {
				t.Fatal("missing compaction progress")
			}
			final := h.progress[len(h.progress)-1]
			if final.Phase != tc.phase || final.Implementation != "native" ||
				!final.RetryAt.IsZero() || !strings.Contains(final.Error, tc.cause.Error()) ||
				!strings.Contains(final.Error, journalErr.Error()) {
				t.Errorf("terminal progress=%+v", final)
			}
		})
	}
}
