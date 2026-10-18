// Package agent runs the model loop of one turn: request a response, run
// its tool calls in order, record everything, and repeat until the model
// answers without tool calls. The loop holds no state of its own; its host
// owns the conversation and persists every message as it is recorded.
package agent

import (
	"context"
	"errors"

	"github.com/cirocosta/gx/internal/event"
	"github.com/cirocosta/gx/internal/llm"
	"github.com/cirocosta/gx/internal/tool"
)

// maxEmpty is how many responses with neither text nor tool calls are
// accepted in a row before the turn fails.
const maxEmpty = 2

// ErrEmptyResponse reports a model that kept answering with nothing.
var ErrEmptyResponse = errors.New("the model returned empty responses")

// Host is the session a turn runs in.
type Host interface {
	llm.Stream
	// Conversation returns the messages the model sees.
	Conversation() []llm.Message
	// Record appends a message to the conversation.
	Record(message event.Message) error
	// Steer delivers pending steering input as user messages and reports
	// whether it delivered any.
	Steer() (bool, error)
	// Approve asks for a decision on a call that changes state.
	Approve(ctx context.Context, call llm.ToolCall, effect string) (bool, error)
	// Activity reports what the turn is doing.
	Activity(text string)
	// Compacted replaces all but the last keep messages of the
	// conversation with summary.
	Compacted(summary string, keep int) error
}

// Loop runs turns with one provider and tool set.
type Loop struct {
	Provider     llm.Provider
	Tools        *tool.Set
	Instructions string
	Session      string
	Compactor    *Compactor
}

// Run runs one turn. It returns when the model answers without tool calls
// and no steering input waits, or with the first error. A canceled context
// leaves calls without results; the host closes them.
func (l *Loop) Run(ctx context.Context, h Host) (llm.Usage, error) {
	var usage llm.Usage
	empty := 0
	for {
		done, err := l.step(ctx, h, &usage, &empty)
		if done || err != nil {
			return usage, err
		}
	}
}

// step requests one response and runs its tool calls. It reports whether
// the turn is done. empty counts consecutive empty responses.
func (l *Loop) step(ctx context.Context, h Host, usage *llm.Usage, empty *int) (bool, error) {
	if _, err := h.Steer(); err != nil {
		return false, err
	}
	response, err := l.respond(ctx, h, usage)
	if err != nil {
		return false, err
	}
	message := response.Message
	if message.Text == "" && len(message.ToolCalls) == 0 {
		if *empty++; *empty > maxEmpty {
			return false, ErrEmptyResponse
		}
		return false, nil
	}
	*empty = 0
	if err := h.Record(event.Message{Message: message}); err != nil {
		return false, err
	}
	if len(message.ToolCalls) == 0 {
		return l.finished(h)
	}
	return false, l.call(ctx, h, message.ToolCalls)
}

// finished reports whether the turn can end: no steering input arrived
// while the model answered.
func (l *Loop) finished(h Host) (bool, error) {
	steered, err := h.Steer()
	return !steered, err
}

// respond requests one response, compacting the context first when it is
// close to the model's window, and once more if the provider rejects it as
// too long.
func (l *Loop) respond(ctx context.Context, h Host, usage *llm.Usage) (llm.Response, error) {
	if err := l.Compactor.MaybeCompact(ctx, h, l.request(h), false); err != nil {
		return llm.Response{}, err
	}
	h.Activity("waiting for " + l.Provider.Model())
	response, err := l.Provider.Complete(ctx, l.request(h), h)
	if errors.Is(err, llm.ErrContextLimit) && ctx.Err() == nil {
		if err := l.Compactor.MaybeCompact(ctx, h, l.request(h), true); err != nil {
			return llm.Response{}, err
		}
		response, err = l.Provider.Complete(ctx, l.request(h), h)
	}
	usage.InputTokens += response.Usage.InputTokens
	usage.OutputTokens += response.Usage.OutputTokens
	return response, err
}

func (l *Loop) request(h Host) llm.Request {
	return llm.Request{
		Session:      l.Session,
		Instructions: l.Instructions,
		Messages:     h.Conversation(),
		Tools:        l.Tools.Specs(),
	}
}

// call runs tool calls in order and records each result.
func (l *Loop) call(ctx context.Context, h Host, calls []llm.ToolCall) error {
	for _, call := range calls {
		text, failed, err := l.run(ctx, h, call)
		if err != nil {
			return err
		}
		err = h.Record(event.Message{
			Message: llm.Message{Role: llm.Tool, ToolCallID: call.ID, Text: text},
			Failed:  failed,
		})
		if err != nil {
			return err
		}
		// a result that arrived is recorded even when the turn was
		// interrupted meanwhile, since the call may have taken effect.
		if err := ctx.Err(); err != nil {
			return err
		}
	}
	return nil
}

func (l *Loop) run(ctx context.Context, h Host, call llm.ToolCall) (string, bool, error) {
	if effect := l.Tools.Effect(call); effect != "" {
		approved, err := h.Approve(ctx, call, effect)
		if err != nil {
			return "", false, err
		}
		if !approved {
			return "the user denied this action; do not retry it unchanged", true, nil
		}
	}
	h.Activity("running " + call.Name)
	text, failed := l.Tools.Run(ctx, call)
	return text, failed, nil
}
