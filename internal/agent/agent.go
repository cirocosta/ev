// Package agent runs the model loop of one turn: request a response, run
// independent reads together and other tools in order, record everything,
// and repeat until the model answers without tool calls. The loop holds no
// state of its own; its host owns and persists the conversation.
package agent

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"sync"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
	"github.com/cirocosta/ev/internal/visual"
)

// tooManySubagents is the result of a subagent call past tool.MaxSubagents.
var tooManySubagents = fmt.Sprintf(
	"at most %d subagents run at once; wait for these first", tool.MaxSubagents)

// maxEmpty is how many responses with neither text nor tool calls are
// accepted in a row before the turn fails.
const maxEmpty = 2

const deniedActionResult = "the user denied this action; do not retry it unchanged"

// maxCommentary bounds the answers in a row that say they are not final,
// which continue the turn without a tool call.
const maxCommentary = 3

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
	// PendingSteer reports human steering without delivering context or child
	// results. It lets the loop finish started work before closing stale calls.
	PendingSteer() bool
	// Approve asks for a decision on a call that changes state.
	Approve(ctx context.Context, call llm.ToolCall, effect string) (bool, error)
	// Activity reports what the turn is doing.
	Activity(text string)
	// Compacted replaces all but the last keep messages of the
	// conversation with the summary of compact, which the host completes
	// with where the kept messages start.
	Compacted(compact event.Compact, keep int) error
	// CompactionAttempt persists request diagnostics before work continues.
	CompactionAttempt(event.CompactAttempt) error
}

// Loop runs turns with one provider and tool set.
type Loop struct {
	Validator    visual.Validator
	Provider     llm.Provider
	Tools        *tool.Set
	Instructions string
	Session      string
	CacheKey     string
	// Window is the model's context size in tokens; zero never compacts.
	Window int
	// CompactAt overrides the automatic compaction threshold; zero uses
	// 80% of the usable window.
	CompactAt int
	// Blob reads the attachments of user messages by ref.
	Blob func(ref string) ([]byte, error)
	// BeforeRequest restores requested context before estimation and after
	// compaction. It runs on the turn goroutine, outside the host's lock.
	BeforeRequest func(context.Context) error
}

// Run runs one turn. It returns when the model answers without tool calls
// and no steering input waits, or with the first error. A canceled context
// leaves calls without results; the host closes them.
func (l *Loop) Run(ctx context.Context, h Host) (llm.Usage, error) {
	var t turn
	for {
		done, err := l.step(ctx, h, &t)
		if done || err != nil {
			return t.usage, err
		}
	}
}

// turn is what the loop counts during one turn.
type turn struct {
	usage llm.Usage
	// empty counts consecutive empty responses.
	empty int
	// commentary counts consecutive nonfinal answers without tool calls.
	commentary int
	// calls counts the tool calls run so far.
	calls   int
	planned bool
	// nudged is set once the turn was reminded to plan.
	nudged  bool
	repairs int
	// an unfixable block stops automatic repair for the rest of this turn.
	repairStopped bool
}

// step requests one response and runs its tool calls. It reports whether
// the turn is done.
func (l *Loop) step(ctx context.Context, h Host, t *turn) (bool, error) {
	if _, err := h.Steer(); err != nil {
		return false, err
	}
	response, call, err := l.respond(ctx, h, &t.usage)
	if err != nil {
		return false, err
	}
	message := response.Message
	if message.Text == "" && len(message.ToolCalls) == 0 {
		if t.empty++; t.empty > maxEmpty {
			return false, ErrEmptyResponse
		}
		return false, nil
	}
	t.empty = 0
	if err := h.Record(
		event.Message{Message: message, Call: call, MCPCalls: l.mcpCalls(message)},
	); err != nil {
		return false, err
	}
	if len(message.ToolCalls) > 0 {
		t.commentary = 0
		return false, l.call(ctx, h, t, message.ToolCalls)
	}
	if t.continues(message) {
		return false, nil
	}
	if err := l.repairDiagrams(ctx, h, t, message.Text); err != nil {
		return false, err
	}
	// the turn ends unless steering input arrived meanwhile.
	steered, err := h.Steer()
	return !steered, err
}

// mcpCalls captures only active identities, without advancing pending selections.
func (l *Loop) mcpCalls(message llm.Message) map[string]event.MCPCall {
	if message.Role != llm.Assistant {
		return nil
	}
	var identities map[string]event.MCPCall
	for _, call := range message.ToolCalls {
		if identity, ok := l.Tools.MCPIdentity(call.Name); ok {
			if identities == nil {
				identities = make(map[string]event.MCPCall)
			}
			identities[call.ID] = identity
		}
	}
	return identities
}

// respond requests one response, compacting the context first when it is
// close to the model's window, and once more if the provider rejects it as
// too long. It describes the call that answered.
func (l *Loop) respond(
	ctx context.Context,
	h Host,
	usage *llm.Usage,
) (llm.Response, *event.ModelCall, error) {
	if err := l.prepare(ctx); err != nil {
		return llm.Response{}, nil, err
	}
	if err := l.compact(ctx, h, usage, false); err != nil {
		return llm.Response{}, nil, err
	}
	if err := l.prepare(ctx); err != nil {
		return llm.Response{}, nil, err
	}
	h.Activity("waiting for " + l.Provider.Model())
	start := time.Now()
	response, err := l.Provider.Complete(ctx, l.request(h), h)
	if errors.Is(err, llm.ErrContextLimit) && ctx.Err() == nil {
		if err := l.compact(ctx, h, usage, true); err != nil {
			return llm.Response{}, nil, err
		}
		if err := l.prepare(ctx); err != nil {
			return llm.Response{}, nil, err
		}
		h.Activity("waiting for " + l.Provider.Model())
		start = time.Now()
		response, err = l.Provider.Complete(ctx, l.request(h), h)
	}
	usage.Add(response.Usage)
	return response, event.NewModelCall(start, response), err
}

func (l *Loop) prepare(ctx context.Context) error {
	if l.BeforeRequest != nil {
		return l.BeforeRequest(ctx)
	}
	return ctx.Err()
}

func (l *Loop) request(h Host) llm.Request {
	return llm.Request{
		Session:      l.Session,
		CacheKey:     l.CacheKey,
		Instructions: l.Instructions,
		Messages:     h.Conversation(),
		Tools:        l.Tools.Specs(),
		Blob:         l.Blob,
	}
}

// outcome is the result of one tool call. err is set when the call ran
// no tool and has no result to record.
type outcome struct {
	nestedCalls int
	planned     bool
	data        json.RawMessage
	text        string
	attachments []llm.Attachment
	failed      bool
	skipped     bool
	facts       *event.Facts
	run         *event.Run
	err         error
}

// call runs tool calls in batches and records each result in call order.
func (l *Loop) call(ctx context.Context, h Host, t *turn, calls []llm.ToolCall) error {
	for len(calls) > 0 {
		if err := ctx.Err(); err != nil {
			return err
		}
		if h.PendingSteer() {
			return skipCalls(h, calls)
		}
		n, err := l.execute(ctx, h, t, calls[:l.batchLen(calls)])
		if err != nil {
			return err
		}
		calls = calls[n:]
	}
	return nil
}

func (l *Loop) execute(ctx context.Context, h Host, t *turn, calls []llm.ToolCall) (int, error) {
	if calls[0].Name == tool.CodeModeTool {
		o, err := l.codeMode(ctx, h, calls[0])
		if err != nil {
			return 1, err
		}
		outcomes := []outcome{o}
		t.count(h, outcomes)
		return 1, record(ctx, h, calls[:1], outcomes)
	}
	if l.Tools.ReadKey(calls[0]) != "" {
		return l.reads(ctx, h, t, calls)
	}
	outcomes := l.batch(ctx, h, calls)
	t.count(h, outcomes)
	return len(calls), record(ctx, h, calls, outcomes)
}

// skipCalls closes work before the steering message, keeping tool replies
// adjacent and leaving no implied execution for recovery or forks.
func skipCalls(h Host, calls []llm.ToolCall) error {
	for _, call := range calls {
		if err := recordOutcome(h, call, skippedOutcome()); err != nil {
			return err
		}
	}
	return nil
}

func skippedOutcome() outcome {
	return outcome{
		text: "Skipped before execution because new user input is waiting. " +
			"Reconsider this call after reading it.",
		skipped: true,
	}
}

// continues reports whether an answer without tool calls says it is not
// final, a few times in a row at most.
func (t *turn) continues(message llm.Message) bool {
	if (message.Phase != "commentary" && message.Phase != "partial_answer") ||
		t.commentary >= maxCommentary {
		return false
	}
	t.commentary++
	return true
}

func (t *turn) count(h Host, outcomes []outcome) {
	t.calls += len(outcomes)
	for _, o := range outcomes {
		t.calls += o.nestedCalls
		t.planned = t.planned || o.planned
	}
	hasPlan := t.planned
	if signal, ok := h.(interface{ HasPlan() bool }); ok {
		hasPlan = signal.HasPlan()
	} else {
		hasPlan = hasPlan || planned(h.Conversation())
	}
	if !t.nudged && t.calls >= nudgeAfter && !hasPlan {
		t.nudged = nudge(outcomes)
	}
}

// nudgeAfter is how many tool calls a turn makes before it is reminded to
// plan, unless the session has a plan.
const nudgeAfter = 8

// planReminder follows a tool result once in a turn that works long
// without a plan.
var planReminder = fmt.Sprintf("\n\n[ev: this turn has made %d tool calls and the session has "+
	"no plan. If the task has more than two steps, call %s to record them.]",
	nudgeAfter, tool.PlanTool)

// planned reports whether the conversation has a plan call.
func planned(messages []llm.Message) bool {
	for _, m := range messages {
		for _, c := range m.ToolCalls {
			if c.Name == tool.PlanTool {
				return true
			}
		}
	}
	return false
}

// nudge appends the plan reminder to the last result that will be
// recorded, and reports whether there was one.
func nudge(outcomes []outcome) bool {
	for i := len(outcomes) - 1; i >= 0; i-- {
		if outcomes[i].err == nil {
			outcomes[i].text += planReminder
			return true
		}
	}
	return false
}

// maxParallelReads bounds disk and network work without rejecting extra reads.
const maxParallelReads = 4

// batchLen takes a consecutive read segment, consecutive subagents, or one
// serial call. Nothing crosses a serial call or a subagent invocation.
func (l *Loop) batchLen(calls []llm.ToolCall) int {
	if calls[0].Name == tool.SubagentTool {
		n := 1
		for n < len(calls) && calls[n].Name == tool.SubagentTool {
			n++
		}
		return n
	}
	return l.readBatchLen(calls)
}

// resource dependencies are enforced inside the read window; only serial tools
// end a region, so an unrelated read can pass a repeated consuming key.
func (l *Loop) readBatchLen(calls []llm.ToolCall) int {
	for i, call := range calls {
		if l.Tools.ReadKey(call) == "" {
			return max(1, i)
		}
	}
	return len(calls)
}

// batch joins serial calls or a group of subagent invocations before returning.
// Only subagent overflow fails without running. The caller records results
// on the loop goroutine, since Record is not safe for concurrent use.
func (l *Loop) batch(ctx context.Context, h Host, calls []llm.ToolCall) []outcome {
	outcomes := make([]outcome, len(calls))
	var wg sync.WaitGroup
	for i, call := range calls {
		if call.Name == tool.SubagentTool && i >= tool.MaxSubagents {
			outcomes[i] = outcome{text: tooManySubagents, failed: true}
			continue
		}
		wg.Go(func() { outcomes[i] = l.invoke(ctx, h, call) })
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
		if err := recordOutcome(h, calls[i], o); err != nil {
			return err
		}
	}
	if failure != nil {
		return failure
	}
	return ctx.Err()
}

// recordOutcome encodes one result without deciding whether work should stop.
func recordOutcome(h Host, call llm.ToolCall, o outcome) error {
	return h.Record(event.Message{
		Message: llm.Message{
			Role: llm.Tool, ToolCallID: call.ID, Text: o.text, Attachments: o.attachments,
		},
		Failed: o.failed, Skipped: o.skipped, Facts: o.facts, Run: o.run,
	})
}

// invoke contains a worker's panic; the loop goroutine cannot recover it.
func (l *Loop) invoke(ctx context.Context, h Host, call llm.ToolCall) (o outcome) {
	defer func() {
		if v := recover(); v != nil {
			o = outcome{text: fmt.Sprintf("the call failed: panic: %v", v), failed: true}
		}
	}()
	return l.run(ctx, h, call)
}

// run asks for approval when call changes state, then runs it with the
// call described in its context.
func (l *Loop) run(ctx context.Context, h Host, call llm.ToolCall) outcome {
	if err := ctx.Err(); err != nil {
		return outcome{err: err}
	}
	if effect := l.Tools.Effect(call); effect != "" {
		approved, err := h.Approve(ctx, call, effect)
		if err != nil {
			return outcome{err: err}
		}
		if !approved {
			return outcome{
				text:   deniedActionResult,
				failed: true,
			}
		}
	}
	// cancellation may have raced with an approval decision.
	if err := ctx.Err(); err != nil {
		return outcome{err: err}
	}
	h.Activity("running " + call.Name)
	start := time.Now()
	result := l.Tools.Run(withCall(ctx, h, call), call)
	return outcome{
		text:        result.Text,
		data:        result.Data,
		attachments: result.Attachments,
		failed:      result.Failed,
		facts:       result.Facts,
		run:         &event.Run{Start: start, DurationMS: time.Since(start).Milliseconds()},
	}
}

// withCall adds call's id and the host's approval to the call the session
// set on ctx.
func withCall(ctx context.Context, h Host, call llm.ToolCall) context.Context {
	c := tool.CallFrom(ctx)
	c.ID = call.ID
	c.Approve = func(ctx context.Context, effect string) (bool, error) {
		return h.Approve(ctx, call, effect)
	}
	return tool.WithCall(ctx, c)
}
