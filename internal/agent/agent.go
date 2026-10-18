// Package agent runs the model loop of one turn: request a response, run
// its tool calls in order, record everything, and repeat until the model
// answers without tool calls. The loop holds no state of its own; its host
// owns the conversation and persists every message as it is recorded.
package agent

import (
	"cmp"
	"context"
	"errors"
	"sync"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

// maxSubagents is how many consecutive subagent calls run at once.
const maxSubagents = 4

// tooManySubagents is the result of a subagent call past maxSubagents.
const tooManySubagents = "at most 4 subagents run at once; wait for these first"

// maxEmpty is how many responses with neither text nor tool calls are
// accepted in a row before the turn fails.
const maxEmpty = 2

// ErrEmptyResponse reports a model that kept answering with nothing.
var ErrEmptyResponse = errors.New("the model returned empty responses")

// Host is the session a turn runs in. The loop calls Record, Steer, and
// Compacted from its own goroutine only; Approve and Activity may be called
// concurrently by subagent calls running at once.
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

// Tools runs the tool calls of a turn; *tool.Set implements it.
type Tools interface {
	Specs() []llm.ToolSpec
	Effect(call llm.ToolCall) string
	Run(ctx context.Context, call llm.ToolCall) (result string, failed bool)
}

// Loop runs turns with one provider and tool set.
type Loop struct {
	Provider     llm.Provider
	Tools        Tools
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

// outcome is the result of one tool call. err is set when the call ran
// no tool and has no result to record.
type outcome struct {
	text   string
	failed bool
	err    error
}

// call runs tool calls in batches and records each result in call order.
func (l *Loop) call(ctx context.Context, h Host, calls []llm.ToolCall) error {
	for len(calls) > 0 {
		n := batchLen(calls)
		if err := record(ctx, h, calls[:n], l.batch(ctx, h, calls[:n])); err != nil {
			return err
		}
		calls = calls[n:]
	}
	return nil
}

// batchLen returns how many calls at the head of calls run together: all
// consecutive subagent calls, or one call of any other tool.
func batchLen(calls []llm.ToolCall) int {
	n := 1
	if calls[0].Name != tool.SubagentTool {
		return n
	}
	for n < len(calls) && calls[n].Name == tool.SubagentTool {
		n++
	}
	return n
}

// batch runs calls concurrently, up to maxSubagents of them; the rest fail
// without running. Results are recorded by the caller on the loop
// goroutine, since the host's Record is not safe for concurrent use.
func (l *Loop) batch(ctx context.Context, h Host, calls []llm.ToolCall) []outcome {
	outcomes := make([]outcome, len(calls))
	if len(calls) == 1 {
		outcomes[0] = l.run(ctx, h, calls[0])
		return outcomes
	}
	var wg sync.WaitGroup
	for i, call := range calls {
		if i >= maxSubagents {
			outcomes[i] = outcome{text: tooManySubagents, failed: true}
			continue
		}
		wg.Go(func() { outcomes[i] = l.run(ctx, h, call) })
	}
	wg.Wait()
	return outcomes
}

// record records the results of calls in order. A result that arrived is
// recorded even when the turn was interrupted meanwhile, since the call may
// have taken effect; calls that failed to run are left for the host to
// close.
func record(ctx context.Context, h Host, calls []llm.ToolCall, outcomes []outcome) error {
	var failure error
	for i, o := range outcomes {
		if o.err != nil {
			failure = cmp.Or(failure, o.err)
			continue
		}
		err := h.Record(event.Message{
			Message: llm.Message{Role: llm.Tool, ToolCallID: calls[i].ID, Text: o.text},
			Failed:  o.failed,
		})
		if err != nil {
			return err
		}
	}
	if failure != nil {
		return failure
	}
	return ctx.Err()
}

// run asks for approval when call changes state, then runs it with the
// call described in its context.
func (l *Loop) run(ctx context.Context, h Host, call llm.ToolCall) outcome {
	if effect := l.Tools.Effect(call); effect != "" {
		approved, err := h.Approve(ctx, call, effect)
		if err != nil {
			return outcome{err: err}
		}
		if !approved {
			return outcome{
				text:   "the user denied this action; do not retry it unchanged",
				failed: true,
			}
		}
	}
	h.Activity("running " + call.Name)
	text, failed := l.Tools.Run(withCall(ctx, h, call), call)
	return outcome{text: text, failed: failed}
}

// withCall adds call's id and the host's approval and activity reporting to
// the call the session set on ctx.
func withCall(ctx context.Context, h Host, call llm.ToolCall) context.Context {
	c := tool.CallFrom(ctx)
	c.ID = call.ID
	c.Approve = func(ctx context.Context, effect string) (bool, error) {
		return h.Approve(ctx, call, effect)
	}
	c.Activity = h.Activity
	return tool.WithCall(ctx, c)
}
