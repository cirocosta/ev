package agent

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"unicode/utf8"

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

// Compactor summarizes old messages when the context nears the model's
// window. A nil Compactor never compacts.
type Compactor struct {
	Provider llm.Provider
	// Window is the model's context size in tokens.
	Window int
}

// MaybeCompact compacts the conversation of request when its estimated size
// reaches the threshold, or whenever force is set.
func (c *Compactor) MaybeCompact(
	ctx context.Context,
	h Host,
	request llm.Request,
	force bool,
) error {
	if c == nil {
		return nil
	}
	usable := c.Window - min(8192, c.Window/4)
	if !force && estimate(request)*100 < usable*compactPercent {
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
	response, err := c.Provider.Complete(ctx, llm.Request{
		Session:      request.Session,
		Instructions: summaryInstructions,
		Messages:     []llm.Message{{Role: llm.User, Text: transcript(old)}},
	}, nil)
	if err != nil {
		return fmt.Errorf("compact: %w", err)
	}
	summary := strings.TrimSpace(response.Message.Text)
	if summary == "" || len(response.Message.ToolCalls) != 0 {
		return errors.New("compact: the model returned no summary")
	}
	return h.Compacted(summary, keep)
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

// transcript renders messages as plain text for summarizing.
func transcript(messages []llm.Message) string {
	var out strings.Builder
	for _, m := range messages {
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
