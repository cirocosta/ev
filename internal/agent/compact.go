package agent

import (
	"context"
	"errors"
	"fmt"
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
	before := estimate(request)
	if !force && before*100 < usable*compactPercent {
		return nil
	}
	keep := keepFrom(request.Messages, usable*keepPercent/100)
	if keep >= len(request.Messages) {
		if force {
			return errors.New("the conversation is too long to compact further")
		}
		return nil
	}
	h.Activity("compacting")
	old := request.Messages[:len(request.Messages)-keep]
	start := time.Now()
	response, err := l.Provider.Complete(ctx, llm.Request{
		Session:      request.Session,
		Instructions: summaryInstructions,
		Messages:     []llm.Message{{Role: llm.User, Text: transcript(old)}},
	}, nil)
	usage.Add(response.Usage)
	if err != nil {
		return fmt.Errorf("compact: %w", err)
	}
	summary := strings.TrimSpace(response.Message.Text)
	if summary == "" || len(response.Message.ToolCalls) != 0 {
		return errors.New("compact: the model returned no summary")
	}
	after := request
	after.Messages = append(
		[]llm.Message{{Role: llm.Assistant, Text: summary}},
		request.Messages[len(request.Messages)-keep:]...)
	return h.Compacted(event.Compact{
		Summary:      summary,
		Call:         event.NewModelCall(start, response),
		BeforeTokens: before,
		AfterTokens:  estimate(after),
	}, keep)
}

// estimate approximates the tokens of a request at four bytes per token.
func estimate(request llm.Request) int {
	size := len(request.Instructions)
	for _, t := range request.Tools {
		size += len(t.Description) + len(t.Parameters)
	}
	for _, m := range request.Messages {
		size += len(m.Text) + 64
		for _, call := range m.ToolCalls {
			size += len(call.Arguments) + len(call.Name)
		}
	}
	return size / 4
}

// keepFrom returns how many trailing messages to keep: about tokens worth,
// never starting with a tool result, whose call would be summarized away.
func keepFrom(messages []llm.Message, tokens int) int {
	start := len(messages)
	for size := 0; start > 0 && size < tokens*4; {
		start--
		size += len(messages[start].Text) + 64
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
		fmt.Fprintf(&out, "[%s] %s\n", m.Role, tool.CapAt(m.Text, maxQuoted))
		for _, call := range m.ToolCalls {
			fmt.Fprintf(
				&out,
				"[call %s] %s\n",
				call.Name,
				tool.CapAt(string(call.Arguments), maxQuoted),
			)
		}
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
