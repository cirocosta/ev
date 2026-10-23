package agent

import (
	"context"
	"errors"
	"fmt"
	"math"
	"strconv"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

const (
	// compactPercent of the usable window triggers compaction.
	compactPercent = 80
	// keepPercent of the window is kept as recent messages.
	keepPercent = 5
	// maxTranscript bounds the text summarized in one request.
	maxTranscript = 512 << 10
	// nativePercent of the raw window bounds a native compaction request;
	// Codex accepts up to 95% of the window as input.
	nativePercent = 90
	maxQuoted     = 4 << 10
)

const summaryInstructions = `You compact a coding agent's conversation so it can continue with less context.
Summarize the transcript you are given: the user's requests and constraints, decisions made,
files and commands involved, the current state of the work, open problems, and next steps.
Keep exact names, paths, identifiers, and error messages. Answer with the summary only.`

// replaySizer estimates the bytes of provider replay sent with a message.
// providers without text replay need not implement it.
type replaySizer interface {
	ReplaySize(llm.Message) int
}

// compact replaces the older prefix with a native checkpoint or a portable
// summary. A loop without a Window never compacts; compaction counts as usage.
func (l *Loop) compact(ctx context.Context, h Host, usage *llm.Usage, force bool) error {
	if l.Window == 0 {
		return nil
	}
	request := l.request(h)
	usable := l.Window - min(8192, l.Window/4)
	replay, _ := l.Provider.(replaySizer)
	before := estimate(request, replay)
	threshold := l.CompactAt
	if threshold <= 0 {
		threshold = (usable*compactPercent + 99) / 100
	}
	if !force && before < threshold {
		return nil
	}
	keep := keepFrom(request.Messages, usable*keepPercent/100, replay)
	if keep >= len(request.Messages) {
		if force {
			return fmt.Errorf("%w: the conversation is too long to compact further", ErrCompaction)
		}
		return nil
	}
	h.Activity("compacting")
	old := request.Messages[:len(request.Messages)-keep]
	start := time.Now()
	native, summary := l.compactions(request, old, replay)
	response, err := l.replace(ctx, h, usage, native, summary, start)
	if err != nil {
		return err
	}
	checkpoint := llm.Message{Role: llm.Assistant, Replay: response.Message.Replay}
	if checkpoint.Replay == nil {
		checkpoint.Text = strings.TrimSpace(response.Message.Text)
	}
	after := request
	after.Messages = append(
		[]llm.Message{checkpoint}, request.Messages[len(request.Messages)-keep:]...)
	return h.Compacted(event.Compact{
		Summary:      checkpoint.Text,
		Replay:       checkpoint.Replay,
		Call:         event.NewModelCall(start, response),
		BeforeTokens: before,
		AfterTokens:  estimate(after, replay),
	}, keep)
}

// compaction is one compaction operation: a native checkpoint request when
// native is set, or the portable summary request every provider answers.
type compaction struct {
	native  llm.Compactor
	request llm.Request
	// transcript borrows the old prefix until a portable summary is needed.
	transcript []llm.Message
}

// compactions prepares the operations that can replace old. A native request
// is the structured prefix itself, so it must fit the model's input; a longer
// prefix, such as the whole log after a model switch, gets only the summary,
// whose transcript is bounded.
func (l *Loop) compactions(
	request llm.Request,
	old []llm.Message,
	replay replaySizer,
) (native, summary compaction) {
	summary.request = llm.Request{
		Session: request.Session, Instructions: summaryInstructions,
		SingleAttempt: true,
	}
	summary.transcript = old
	compactor, ok := l.Provider.(llm.Compactor)
	if !ok {
		return native, summary
	}
	request.SingleAttempt = true
	request.Messages = make([]llm.Message, 0, len(old))
	for _, message := range old {
		// recalled facts are refreshed after installation, not embedded again.
		if message.Role == llm.User && event.IsMemory(message.Text) {
			continue
		}
		request.Messages = append(request.Messages, message)
	}
	if estimate(request, replay) <= l.Window*nativePercent/100 {
		native = compaction{native: compactor, request: request}
	}
	return native, summary
}

// replace runs the native operation when there is one, and the summary
// when there is not or the checkpoint was rejected.
func (l *Loop) replace(
	ctx context.Context,
	h Host,
	usage *llm.Usage,
	native, summary compaction,
	start time.Time,
) (llm.Response, error) {
	if native.native == nil {
		return l.summarize(ctx, h, usage, summary, start)
	}
	response, err := l.summarize(ctx, h, usage, native, start)
	if rejected(ctx, err) {
		return l.fallback(ctx, h, usage, summary, start, response)
	}
	return response, err
}

// rejected reports a native failure that repeating cannot fix, such as a
// refused request or a malformed checkpoint. Outages, timeouts, journal
// failures, and cancellation are not: they pause and Resume asks again.
func rejected(ctx context.Context, err error) bool {
	var recording *summaryRecordError
	return err != nil && ctx.Err() == nil && errors.Is(err, ErrCompaction) &&
		!errors.Is(err, context.Canceled) && !errors.As(err, &recording) && !llm.Transient(err)
}

// fallback runs the summary as an operation of its own after a rejected
// checkpoint, so the session can go on; its call totals include the native
// attempts, from the start of the whole compaction.
func (l *Loop) fallback(
	ctx context.Context,
	h Host,
	usage *llm.Usage,
	summary compaction,
	start time.Time,
	native llm.Response,
) (llm.Response, error) {
	started := time.Now()
	response, err := l.summarize(ctx, h, usage, summary, started)
	response.Usage.Add(native.Usage)
	response.Stats.Retries += native.Stats.Retries + 1
	response.Stats.RetryWait += native.Stats.RetryWait
	switch {
	case native.Stats.FirstOutput > 0:
		response.Stats.FirstOutput = native.Stats.FirstOutput
	case response.Stats.FirstOutput > 0:
		response.Stats.FirstOutput += started.Sub(start)
	}
	return response, err
}

// estimate approximates the tokens of a request at four bytes per token.
func estimate(request llm.Request, replay replaySizer) int {
	size := len(request.Instructions)
	for _, t := range request.Tools {
		size += len(t.Description) + len(t.Parameters)
	}
	for _, m := range request.Messages {
		size += messageSize(m, replay)
		for _, call := range m.ToolCalls {
			size += len(call.Arguments) + len(call.Name)
		}
	}
	return size / 4
}

// messageSize approximates the bytes of a message's text and images,
// with room for its framing.
func messageSize(m llm.Message, replay replaySizer) int {
	size := len(m.Text) + 64
	if replay != nil {
		size += replay.ReplaySize(m)
	}
	for _, a := range m.Attachments {
		size += 4 * imageTokens(a.Width, a.Height)
	}
	return size
}

// imageTokens approximates what an image costs the model: it is scaled
// to fit 2048 pixels, then to 768 on its short side, and costs 170
// tokens per 512-pixel tile and 85 more.
func imageTokens(width, height int) int {
	w, h := float64(max(width, 1)), float64(max(height, 1))
	if scale := 2048 / max(w, h); scale < 1 {
		w, h = w*scale, h*scale
	}
	if scale := 768 / min(w, h); scale < 1 {
		w, h = w*scale, h*scale
	}
	tiles := int(math.Ceil(w/512) * math.Ceil(h/512))
	return 85 + 170*tiles
}

// keepFrom returns how many trailing messages to keep: about tokens worth,
// never starting with a tool result, whose call would be summarized away.
func keepFrom(messages []llm.Message, tokens int, replay replaySizer) int {
	start := len(messages)
	for size := 0; start > 0 && size < tokens*4; {
		start--
		size += messageSize(messages[start], replay)
	}
	for start > 0 && messages[start].Role == llm.Tool {
		start--
	}
	return len(messages) - start
}

// transcript renders messages as plain text for summarizing. Memory
// messages are left out: the session shows current facts again after
// the compaction, and a summary would keep stale ones.
func transcript(messages []llm.Message) string {
	var out strings.Builder
	for _, m := range messages {
		if m.Role == llm.User && event.IsMemory(m.Text) {
			continue
		}
		writeMessage(&out, m)
	}
	text := out.String()
	if len(text) > maxTranscript {
		start := len(text) - maxTranscript
		for start < len(text) && !utf8.RuneStart(text[start]) {
			start++
		}
		text = "[earlier transcript omitted]\n" + text[start:]
	}
	return text
}

// writeMessage renders one message, its images, and its tool calls.
func writeMessage(out *strings.Builder, m llm.Message) {
	out.WriteByte('[')
	out.WriteString(m.Role)
	out.WriteString("] ")
	out.WriteString(tool.CapAt(m.Text, maxQuoted))
	out.WriteByte('\n')
	for _, a := range m.Attachments {
		out.WriteString("[image ")
		out.WriteString(a.Name)
		out.WriteString(", ")
		out.WriteString(strconv.Itoa(a.Width))
		out.WriteByte('x')
		out.WriteString(strconv.Itoa(a.Height))
		out.WriteString("]\n")
	}
	for _, call := range m.ToolCalls {
		out.WriteString("[call ")
		out.WriteString(call.Name)
		out.WriteString("] ")
		out.WriteString(tool.CapAt(string(call.Arguments), maxQuoted))
		out.WriteByte('\n')
	}
}

// ErrCompaction identifies a terminal compaction failure with preserved history.
var ErrCompaction = errors.New("compaction failed")

// compactAttempts bounds the provider requests of one compaction.
const compactAttempts = 4

var (
	// compactTimeout bounds the whole operation, including requests and backoff.
	// a response can compact proactively and once more after a context rejection.
	compactTimeout = 5 * time.Minute
	compactBackoff = time.Second
)

type compactionReporter interface {
	Compaction(event.CompactionProgress)
}

func reportCompaction(h Host, progress event.CompactionProgress) {
	if reporter, ok := h.(compactionReporter); ok {
		reporter.Compaction(progress)
	}
}

// summarize asks for a checkpoint or summary, retrying transient failures
// within one shared deadline. Provider retries are off so reported attempts
// count requests.
func (l *Loop) summarize(
	ctx context.Context,
	h Host,
	usage *llm.Usage,
	op compaction,
	started time.Time,
) (llm.Response, error) {
	if op.transcript != nil {
		op.request.Messages = []llm.Message{{Role: llm.User, Text: transcript(op.transcript)}}
	}
	budget, cancel := context.WithTimeout(ctx, compactTimeout)
	defer cancel()
	progress := event.CompactionProgress{Started: started, Implementation: "summary"}
	if op.native != nil {
		progress.Implementation = "native"
	}
	var totals summaryTotals
	for attempt := 1; ; attempt++ {
		progress.Attempt, progress.Phase, progress.RetryAt = attempt, "summarizing", time.Time{}
		progress.Error = ""
		reportCompaction(h, progress)
		response, err := l.recordedSummaryAttempt(budget, h, op, progress)
		usage.Add(response.Usage)
		totals.add(attempt, response)
		response.Usage, response.Stats = totals.usage, totals.stats
		var recording *summaryRecordError
		if err == nil || ctx.Err() != nil || budget.Err() != nil ||
			errors.As(err, &recording) || attempt == compactAttempts || !llm.Transient(err) {
			return response, finishCompaction(ctx, budget, h, progress, err)
		}
		delay := compactBackoff << (attempt - 1)
		progress.Phase, progress.Error = "retrying", err.Error()
		progress.RetryAt = time.Now().Add(delay)
		reportCompaction(h, progress)
		waited := time.Now()
		err = compactWait(budget, delay)
		totals.stats.RetryWait += time.Since(waited)
		if err != nil {
			response.Stats = totals.stats
			return response, finishCompaction(ctx, budget, h, progress, err)
		}
	}
}

// check rejects an answer that cannot replace the earlier messages. A
// summary is text only: reasoning models return their reasoning as replay
// with it, which is dropped.
func (op compaction) check(message *llm.Message) error {
	if op.native != nil {
		if message.Replay == nil || len(message.Replay.Items) == 0 || message.Text != "" ||
			len(message.ToolCalls) != 0 {
			return errors.New("the provider returned no complete native checkpoint")
		}
		return nil
	}
	message.Replay = nil
	if strings.TrimSpace(message.Text) == "" || len(message.ToolCalls) != 0 {
		return errors.New("the model returned no complete summary")
	}
	return nil
}

func finishCompaction(
	ctx, budget context.Context,
	h Host,
	progress event.CompactionProgress,
	err error,
) error {
	progress.RetryAt = time.Time{}
	switch {
	case ctx.Err() != nil:
		err, progress.Phase = errors.Join(ctx.Err(), err), "canceled"
	case budget.Err() != nil:
		err, progress.Phase = fmt.Errorf(
			"%w: %w",
			ErrCompaction,
			errors.Join(budget.Err(), err),
		), "failed"
	case err != nil:
		err, progress.Phase = fmt.Errorf("%w: %w", ErrCompaction, err), "failed"
	default:
		progress.Phase = "completed"
	}
	if progress.Implementation == "native" && progress.Phase == "failed" {
		err = fmt.Errorf(
			"%w; history is preserved; retry or switch provider/model to rebuild context",
			err,
		)
	}
	if err != nil {
		progress.Error = err.Error()
	}
	reportCompaction(h, progress)
	return err
}

func compactWait(ctx context.Context, delay time.Duration) error {
	timer := time.NewTimer(delay)
	defer timer.Stop()
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-timer.C:
		return nil
	}
}

func (l *Loop) summaryAttempt(ctx context.Context, op compaction) (llm.Response, error) {
	if err := ctx.Err(); err != nil {
		return llm.Response{}, err
	}
	var response llm.Response
	var err error
	if op.native != nil {
		response, err = op.native.Compact(ctx, op.request)
	} else {
		response, err = l.Provider.Complete(ctx, op.request, nil)
	}
	if ctx.Err() != nil {
		return response, ctx.Err()
	}
	if err == nil {
		err = op.check(&response.Message)
	}
	return response, err
}
