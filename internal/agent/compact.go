package agent

import (
	"context"
	"errors"
	"fmt"
	"math"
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

// compact summarizes all but the recent messages when the estimated size
// of the next request reaches the threshold, or whenever force is set. A
// loop without a Window never compacts. The summary's tokens count toward
// usage.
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
	response, err := l.summarize(ctx, h, usage, llm.Request{
		Session: request.Session, Instructions: summaryInstructions,
		Messages: []llm.Message{{Role: llm.User, Text: transcript(old)}}, SingleAttempt: true,
	}, start)
	if err != nil {
		return err
	}
	summary := strings.TrimSpace(response.Message.Text)
	after := request
	after.Messages = append(
		[]llm.Message{{Role: llm.Assistant, Text: summary}},
		request.Messages[len(request.Messages)-keep:]...)
	return h.Compacted(event.Compact{
		Summary:      summary,
		Call:         event.NewModelCall(start, response),
		BeforeTokens: before,
		AfterTokens:  estimate(after, replay),
	}, keep)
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
	fmt.Fprintf(out, "[%s] %s\n", m.Role, tool.CapAt(m.Text, maxQuoted))
	for _, a := range m.Attachments {
		fmt.Fprintf(out, "[image %s, %dx%d]\n", a.Name, a.Width, a.Height)
	}
	for _, call := range m.ToolCalls {
		fmt.Fprintf(out, "[call %s] %s\n", call.Name, tool.CapAt(string(call.Arguments), maxQuoted))
	}
}

// ErrCompaction identifies a terminal summary failure, not a failed tool or turn replay.
var ErrCompaction = errors.New("compaction failed")

// compactAttempts bounds the summary requests of one compaction.
const compactAttempts = 4

var (
	// compactTimeout bounds one summary request: long enough for a slow
	// model to summarize maxTranscript, as the viewer shows the time
	// spent and each retry.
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

// summarize asks for the summary, retrying transient failures with a
// doubling backoff; the provider's own retries are off, so the attempts
// reported are the requests made.
func (l *Loop) summarize(
	ctx context.Context,
	h Host,
	usage *llm.Usage,
	request llm.Request,
	started time.Time,
) (llm.Response, error) {
	progress := event.CompactionProgress{Started: started}
	var totals summaryTotals
	for attempt := 1; ; attempt++ {
		progress.Attempt, progress.Phase, progress.RetryAt = attempt, "summarizing", time.Time{}
		progress.Error = ""
		reportCompaction(h, progress)
		response, err := l.recordedSummaryAttempt(ctx, h, request, progress)
		usage.Add(response.Usage)
		totals.add(attempt, response)
		response.Usage, response.Stats = totals.usage, totals.stats
		if ctx.Err() != nil {
			return response, errors.Join(ctx.Err(), err)
		}
		if err == nil {
			return response, nil
		}
		var recording *summaryRecordError
		if errors.As(err, &recording) || attempt == compactAttempts || !llm.Transient(err) {
			return response, fmt.Errorf("%w: %w", ErrCompaction, err)
		}
		delay := compactBackoff << (attempt - 1)
		progress.Phase, progress.Error = "retrying", err.Error()
		progress.RetryAt = time.Now().Add(delay)
		reportCompaction(h, progress)
		waited := time.Now()
		err = compactWait(ctx, delay)
		totals.stats.RetryWait += time.Since(waited)
		if err != nil {
			response.Stats = totals.stats
			return response, err
		}
	}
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

func (l *Loop) summaryAttempt(ctx context.Context, request llm.Request) (llm.Response, error) {
	if err := ctx.Err(); err != nil {
		return llm.Response{}, err
	}
	call, cancel := context.WithTimeout(ctx, compactTimeout)
	defer cancel()
	response, err := l.Provider.Complete(call, request, nil)
	if ctx.Err() != nil {
		return response, ctx.Err()
	}
	if err == nil &&
		(strings.TrimSpace(response.Message.Text) == "" || len(response.Message.ToolCalls) != 0) {
		err = errors.New("the model returned no complete summary")
	}
	return response, err
}
