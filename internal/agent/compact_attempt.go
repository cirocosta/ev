package agent

import (
	"context"
	"errors"
	"fmt"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// summaryTotals uses one scope for the compact event's timing and usage.
// Attempt events retain the individual requests, even when no summary commits.
type summaryTotals struct {
	usage llm.Usage
	stats llm.Stats
}

func (t *summaryTotals) add(attempt int, response llm.Response) {
	t.usage.Add(response.Usage)
	t.stats.Retries = attempt - 1
	if t.stats.FirstOutput == 0 && response.Stats.FirstOutput > 0 {
		t.stats.FirstOutput = response.Stats.FirstOutput
	}
}

// summaryRecordError prevents a journal failure from being retried as a
// provider failure, even if the underlying disk error implements net.Error.
type summaryRecordError struct{ error }

func (e *summaryRecordError) Unwrap() error { return e.error }

func (l *Loop) recordedSummaryAttempt(
	ctx context.Context,
	h Host,
	request llm.Request,
	progress event.CompactionProgress,
) (llm.Response, error) {
	if err := ctx.Err(); err != nil {
		return llm.Response{}, err
	}
	// each request receives the remaining operation budget, including prior
	// requests and backoff; round sub-millisecond budgets up for diagnostics.
	deadline, _ := ctx.Deadline()
	timeoutMS := max(int64(1), time.Until(deadline).Milliseconds())
	a := event.CompactAttempt{
		Started: progress.Started, Attempt: progress.Attempt, Phase: "started",
		TimeoutMS: timeoutMS, Implementation: progress.Implementation,
		Call: event.ModelCall{Start: time.Now()},
	}
	if err := h.CompactionAttempt(a); err != nil {
		return llm.Response{}, &summaryRecordError{fmt.Errorf("record compaction start: %w", err)}
	}
	requested := time.Now()
	response, err := l.summaryAttempt(ctx, request)
	if response.Stats.FirstOutput > 0 {
		response.Stats.FirstOutput += requested.Sub(a.Call.Start)
	}
	a.Phase, a.Call = "finished", *event.NewModelCall(a.Call.Start, response)
	if err != nil {
		a.Error = err.Error()
	}
	if ctx.Err() == nil && progress.Attempt < compactAttempts && llm.Transient(err) {
		a.RetryAt = time.Now().Add(compactBackoff << (progress.Attempt - 1))
	}
	if recordErr := h.CompactionAttempt(a); recordErr != nil {
		err = &summaryRecordError{
			errors.Join(err, fmt.Errorf("record compaction finish: %w", recordErr)),
		}
	}
	// provider first-output timing is relative to this request, while the
	// aggregate compact call starts before any attempts or backoffs.
	if response.Stats.FirstOutput > 0 {
		response.Stats.FirstOutput += a.Call.Start.Sub(progress.Started)
	}
	return response, err
}
