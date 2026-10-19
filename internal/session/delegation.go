package session

import (
	"context"
	"fmt"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

type delegator struct {
	s         *Session
	transport tool.Subagents
}

func (d *delegator) Machines(ctx context.Context, c tool.Call) (string, error) {
	return d.transport.Machines(ctx, c)
}
func delegateFailure(err error) tool.Result { return tool.Result{Failed: true, Text: err.Error()} }
func (d *delegator) Run(ctx context.Context, c tool.Call, r tool.SubagentRequest) tool.Result {
	if r.Task == "" {
		return d.existing(ctx, c, r)
	}
	s := d.s
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.closing {
		return delegateFailure(ErrClosed)
	}
	if s.state.DelegationActive() >= tool.MaxSubagents {
		return delegateFailure(
			fmt.Errorf("at most %d children may be active; wait for one", tool.MaxSubagents),
		)
	}
	child := event.ChildID(c.Session, c.ID)
	intent := event.Delegation{
		Action:      "start",
		Child:       child,
		Call:        c.ID,
		Machine:     r.Machine,
		Task:        r.Task,
		Cwd:         r.Cwd,
		Permissions: c.Permissions,
		Status:      "starting",
	}
	if err := s.appendLocked(
		event.Event{Type: event.TypeDelegation, Delegation: &intent},
	); err != nil {
		return delegateFailure(err)
	}
	d.launchLocked(*s.state.Delegation(child), c)
	return tool.Result{
		Text: "subagent " + child + " scheduled; use session to wait or action=stop to stop it",
		Facts: &event.Facts{
			Subagent: &event.SubagentFacts{Child: child, Machine: r.Machine, Status: "starting"},
		},
	}
}

func (d *delegator) existing(ctx context.Context, c tool.Call, r tool.SubagentRequest) tool.Result {
	s := d.s
	s.mu.Lock()
	child := s.state.Delegation(r.Session)
	if child == nil {
		s.mu.Unlock()
		return delegateFailure(fmt.Errorf("session is not an owned delegation"))
	}
	launch := *child
	s.mu.Unlock()
	if r.Action == "stop" {
		runner, ok := d.transport.(tool.AsyncSubagents)
		if !ok {
			return delegateFailure(fmt.Errorf("transport does not support stop"))
		}
		c.Permissions = launch.Permissions
		r.Machine = launch.Machine
		return runner.Stop(ctx, c, r)
	}
	return d.wait(ctx, r.Session)
}

func pendingSteering(queue []event.Input) bool {
	for _, input := range queue {
		if input.Mode == event.Steer {
			return true
		}
	}
	return false
}

func (d *delegator) wait(ctx context.Context, child string) tool.Result {
	timer := time.NewTimer(time.Minute)
	defer timer.Stop()
	for {
		s := d.s
		s.mu.Lock()
		state := *s.state.Delegation(child)
		changed := s.changed
		yield := pendingSteering(s.state.Queue())
		s.mu.Unlock()
		if state.Terminal() {
			return tool.Result{
				Text: "subagent " + child + " completed; its result will be delivered separately",
			}
		}
		if yield {
			return tool.Result{Text: "wait yielded to pending input; child continues running"}
		}
		select {
		case <-changed:
		case <-ctx.Done():
			return tool.Result{Text: "wait canceled; child continues running"}
		case <-timer.C:
			return tool.Result{Text: "wait timed out; child continues running"}
		}
	}
}

func (d *delegator) launchLocked(state event.DelegationState, c tool.Call) {
	s := d.s
	s.followers.Add(1)
	go func() { defer s.followers.Done(); d.follow(state, c) }()
}

func (d *delegator) follow(state event.DelegationState, c tool.Call) {
	s := d.s
	c.Activity = nil
	c.Permissions = state.Permissions
	c.ID = state.Call
	c.Approve = d.approver(state, c)
	c.ChildActivity = d.reportChild
	c.ChildStarted = func(f event.SubagentFacts) error { return d.update(state.Child, "running", f.Machine, "") }
	r := tool.SubagentRequest{Task: state.Task, Machine: state.Machine, Cwd: state.Cwd}
	retry := time.Second
	for s.followCtx.Err() == nil {
		result := d.observe(c, r)
		if s.followCtx.Err() != nil {
			return
		}
		status := resultStatus(result)
		if err := d.update(state.Child, status, resultMachine(result), result.Text); err != nil {
			return
		}
		if (event.DelegationState{Status: status}).Terminal() {
			return
		}
		select {
		case <-s.followCtx.Done():
			return
		case <-time.After(retry):
			retry = min(2*retry, 30*time.Second)
		}
	}
}

func (d *delegator) observe(c tool.Call, r tool.SubagentRequest) tool.Result {
	if runner, ok := d.transport.(tool.AsyncSubagents); ok {
		return runner.Observe(d.s.followCtx, c, r)
	}
	result := d.transport.Run(d.s.followCtx, c, r)
	if result.Facts == nil {
		result.Facts = &event.Facts{}
	}
	if result.Facts.Subagent == nil {
		status := event.Done
		if result.Failed {
			status = event.Failed
		}
		result.Facts.Subagent = &event.SubagentFacts{Status: status}
	}
	return result
}

func resultMachine(r tool.Result) string {
	if r.Facts != nil && r.Facts.Subagent != nil {
		return r.Facts.Subagent.Machine
	}
	return ""
}

func resultStatus(r tool.Result) string {
	if r.Facts != nil && r.Facts.Subagent != nil && r.Facts.Subagent.Status != "" {
		return r.Facts.Subagent.Status
	}
	return "unreachable"
}

func (d *delegator) update(child, status, machine, text string) error {
	s := d.s
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.closing {
		return ErrClosed
	}
	old := s.state.Delegation(child)
	if old == nil || old.Terminal() ||
		old.Status == status && (machine == "" || old.Machine == machine) &&
			(status == "unreachable" || old.Text == text) {
		return nil
	}
	err := s.appendLocked(
		event.Event{
			Type: event.TypeDelegation,
			Delegation: &event.Delegation{
				Action:  "update",
				Child:   child,
				Status:  status,
				Machine: machine,
				Text:    text,
			},
		},
	)
	if err == nil && s.state.Turn == "" {
		s.startTurnLocked()
	}
	return err
}

func (s *Session) pauseDelegationsLocked() error {
	if len(s.state.Delegations) == 0 {
		return nil
	}
	return s.appendLocked(
		event.Event{Type: event.TypeDelegation, Delegation: &event.Delegation{Action: "pause"}},
	)
}

func (s *Session) deliverDelegationsLocked(paused bool) (bool, error) {
	delivered := false
	for _, d := range s.state.Delegations {
		if !d.Terminal() || d.Delivered || d.Paused && !paused {
			continue
		}
		err := s.appendLocked(
			event.Event{
				Type: event.TypeMessage,
				Message: &event.Message{
					Message:    llm.Message{Role: llm.User, Text: event.DelegationText(d)},
					Delegation: d.Child,
				},
			},
		)
		if err != nil {
			return delivered, err
		}
		delivered = true
	}
	return delivered, nil
}

func (d *delegator) approver(
	state event.DelegationState,
	c tool.Call,
) func(context.Context, string) (bool, error) {
	return func(ctx context.Context, effect string) (bool, error) {
		if state.Permissions != event.Ask {
			return true, nil
		}
		return (&turn{s: d.s, delegation: state.Child}).Approve(
			ctx,
			llm.ToolCall{ID: c.ID, Name: tool.SubagentTool},
			effect,
		)
	}
}

func (s *Session) recoverDelegationsLocked() error {
	if err := s.pauseDelegationsLocked(); err != nil {
		return err
	}
	if s.state.Approval != nil && s.state.Approval.Delegation != "" {
		_ = s.endLocked(
			event.Event{
				Type:     event.TypeDecision,
				Decision: &event.Decision{Approval: s.state.Approval.ID, Reason: "withdrawn"},
			},
		)
	}
	if s.state.Closed || s.deps.Subagents == nil {
		return nil
	}
	d := &delegator{s: s, transport: s.deps.Subagents}
	for _, child := range s.state.Delegations {
		if !child.Terminal() {
			d.launchLocked(
				child,
				tool.Call{
					Session: s.state.Session.ID,
					ID:      child.Call,
					Dir:     s.state.Session.Cwd,
					Env:     s.env,
				},
			)
		}
	}
	return nil
}

func (d *delegator) reportChild(e event.Event) {
	s := d.s
	s.mu.Lock()
	defer s.mu.Unlock()
	if !s.closing {
		s.broadcastLocked(e)
	}
}
