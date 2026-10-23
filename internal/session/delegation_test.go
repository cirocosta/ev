package session

import (
	"context"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

type blockingDelegate struct {
	started chan struct{}
	release chan struct{}
}

func (b *blockingDelegate) Machines(context.Context, tool.Call) (string, error) { return "", nil }

func (b *blockingDelegate) Observe(
	ctx context.Context,
	_ tool.Call,
	_ tool.SubagentRequest,
) tool.Result {
	close(b.started)
	select {
	case <-b.release:
		return tool.Result{
			Text:  "child finished",
			Facts: &event.Facts{Subagent: &event.SubagentFacts{Status: event.Done}},
		}
	case <-ctx.Done():
		return tool.Result{Failed: true, Text: ctx.Err().Error()}
	}
}

func (b *blockingDelegate) Stop(context.Context, tool.Call, tool.SubagentRequest) tool.Result {
	return tool.Result{}
}

func TestDelegationDoesNotBlockSteering(t *testing.T) {
	b := &blockingDelegate{make(chan struct{}), make(chan struct{})}
	h := newHarnessWith(t, b, call(tool.SubagentTool, `{"task":"work"}`), say("steering handled"))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "delegate")
	<-b.started
	defer close(b.release)
	submit(t, s, "a", event.Steer, "change direction")
	timer := time.NewTimer(300 * time.Millisecond)
	defer timer.Stop()
	for {
		select {
		case e := <-sub.C:
			if e.Type == event.TypeTurnEnd {
				return
			}
		case <-timer.C:
			t.Fatal("steering blocked behind child completion")
		}
	}
}

func TestDelegationWaitYieldsWithoutCancelingChild(t *testing.T) {
	b := &blockingDelegate{make(chan struct{}), make(chan struct{})}
	h := newHarnessWith(t, b)
	s := h.create(event.FullAccess)
	s.mu.Lock()
	child := event.ChildID(s.state.Session.ID, "launch")
	err := s.appendLocked(
		event.Event{
			Type: event.TypeDelegation,
			Delegation: &event.Delegation{
				Action:      "start",
				Child:       child,
				Call:        "launch",
				Task:        "work",
				Permissions: event.FullAccess,
				Status:      "starting",
			},
		},
	)
	s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	d := &delegator{s: s, transport: b}
	if err := d.update(child, "unreachable", "", "offline"); err != nil {
		t.Fatal(err)
	}
	before := s.snapshot().LastSeq
	if err := d.update(child, "unreachable", "", "still offline"); err != nil {
		t.Fatal(err)
	}
	if after := s.snapshot().LastSeq; after != before {
		t.Fatal("repeated unreachable observation appended an event")
	}
	s.mu.Lock()
	err = s.appendLocked(
		event.Event{
			Type:  event.TypeInput,
			Input: &event.Input{ID: "queued", Mode: event.Queue, Text: "later"},
		},
	)
	s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	done := make(chan tool.Result, 1)
	go func() { done <- d.wait(t.Context(), child) }()
	select {
	case result := <-done:
		t.Fatalf("wait yielded to unconsumable queued input: %+v", result)
	case <-time.After(50 * time.Millisecond):
	}
	s.mu.Lock()
	err = s.appendLocked(
		event.Event{
			Type:  event.TypeInput,
			Input: &event.Input{ID: "steering", Mode: event.Steer, Text: "change"},
		},
	)
	s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	select {
	case result := <-done:
		if result.Failed {
			t.Fatal(result.Text)
		}
	case <-time.After(time.Second):
		t.Fatal("wait ignored steering")
	}
	if state := s.snapshot(); state.DelegationActive() != 1 {
		t.Fatal("steering stopped the child")
	}
}

func TestIdleChildApprovalRequiresExplicitDecision(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	result := make(chan bool, 1)
	host := &turn{s: s, delegation: "child"}
	go func() {
		ok, _ := host.Approve(
			t.Context(),
			llm.ToolCall{ID: "child-call", Name: "shell"},
			"child needs permission",
		)
		result <- ok
	}()
	approval := await(t, sub, event.TypeApproval).Approval
	if approval.Delegation != "child" {
		t.Fatal("approval lost delegation")
	}
	select {
	case <-result:
		t.Fatal("child approval inherited parent full access")
	default:
	}
	if err := s.Decide("a", event.Decision{Approval: approval.ID, Approved: true}); err != nil {
		t.Fatal(err)
	}
	if !<-result {
		t.Fatal("explicit approval not relayed")
	}
}

type resolvedDelegate struct {
	blockingDelegate
	calls int
}

func (b *resolvedDelegate) Observe(
	_ context.Context,
	c tool.Call,
	_ tool.SubagentRequest,
) tool.Result {
	b.calls++
	if err := c.ChildStarted(event.SubagentFacts{Machine: "resolved-local"}); err != nil {
		return delegateFailure(err)
	}
	return tool.Result{
		Failed: true,
		Text:   "invalid cwd",
		Facts:  &event.Facts{Subagent: &event.SubagentFacts{Status: event.Failed}},
	}
}

func TestDelegationPersistsResolvedMachineAndStopsOnLaunchFailure(t *testing.T) {
	b := &resolvedDelegate{}
	h := newHarnessWith(t, b)
	s := h.create(event.FullAccess)
	child := event.ChildID(s.snapshot().Session.ID, "launch")
	s.mu.Lock()
	err := s.appendLocked(event.Event{Type: event.TypeDelegation, Delegation: &event.Delegation{
		Action:      "start",
		Child:       child,
		Call:        "launch",
		Task:        "work",
		Permissions: event.FullAccess,
		Status:      "starting",
	}})
	s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	d := &delegator{s: s, transport: b}
	initial := s.snapshot()
	d.follow(*initial.Delegation(child), tool.Call{Session: initial.Session.ID})
	if b.calls != 1 {
		t.Fatalf("terminal launch retried %d times", b.calls)
	}
	state := s.snapshot()
	got := state.Delegation(child)
	if got.Machine != "resolved-local" || got.Status != event.Failed {
		t.Fatalf("lost resolved machine or terminal failure: %+v", got)
	}
}

// offlineDelegate never reaches its machine.
type offlineDelegate struct{}

func (offlineDelegate) Machines(context.Context, tool.Call) (string, error) { return "", nil }
func (offlineDelegate) Observe(context.Context, tool.Call, tool.SubagentRequest) tool.Result {
	return tool.Result{Failed: true, Text: "xps runs no ev server of this version"}
}

func (o offlineDelegate) Stop(
	ctx context.Context,
	c tool.Call,
	r tool.SubagentRequest,
) tool.Result {
	return o.Observe(ctx, c, r)
}

// startOffline records the launch of a child that will never start.
func startOffline(t *testing.T) (*Session, *delegator, string) {
	t.Helper()
	h := newHarnessWith(t, offlineDelegate{}, say("noted"), say("noted"))
	s := h.create(event.FullAccess)
	child := event.ChildID(s.state.Session.ID, "launch")
	s.mu.Lock()
	err := s.appendLocked(event.Event{
		Type: event.TypeDelegation,
		Delegation: &event.Delegation{
			Action: "start", Child: child, Call: "launch", Machine: "xps", Task: "work",
			Permissions: event.FullAccess, Status: "starting",
		},
	})
	s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	return s, &delegator{s: s, transport: offlineDelegate{}}, child
}

func TestAChildThatNeverStartsFailsInBoundedTime(t *testing.T) {
	retry := followRetry
	followRetry = time.Millisecond
	defer func() { followRetry = retry }()
	s, d, child := startOffline(t)
	s.mu.Lock()
	state := *s.state.Delegation(child)
	s.mu.Unlock()
	d.follow(state, tool.Call{Session: s.state.Session.ID})
	s.mu.Lock()
	defer s.mu.Unlock()
	got := s.state.Delegation(child)
	if got.Status != event.Failed {
		t.Fatalf("status = %q, want failed", got.Status)
	}
	if s.state.DelegationActive() != 0 {
		t.Fatal("a child that never started still holds a slot")
	}
}

func TestStoppingAnUnreachableChildAbandonsIt(t *testing.T) {
	s, d, child := startOffline(t)
	result := d.existing(
		context.Background(),
		tool.Call{Session: s.state.Session.ID},
		tool.SubagentRequest{Session: child, Action: "stop"},
	)
	if result.Failed {
		t.Fatalf("stop failed: %s", result.Text)
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if got := s.state.Delegation(child).Status; got != event.Interrupted {
		t.Fatalf("status = %q, want interrupted", got)
	}
}

func TestDelegationWaitFeedback(t *testing.T) {
	for _, status := range []string{"starting", "running", "unreachable", event.Done, event.Failed, event.Interrupted} {
		for _, mode := range []string{"timeout", "cancel", "yield", "paused", "delivered"} {
			t.Run(status+"/"+mode, func(t *testing.T) {
				state := event.DelegationState{
					Child:     "child",
					Machine:   "host",
					Status:    status,
					Text:      "recorded detail",
					Paused:    mode == "paused",
					Delivered: mode == "delivered",
				}
				s := &Session{
					state:   event.State{Delegations: []event.DelegationState{state}},
					changed: make(chan struct{}),
				}
				ctx, cancel := context.WithCancel(t.Context())
				defer cancel()
				timeout := make(chan time.Time, 1)
				if mode == "cancel" {
					cancel()
				} else {
					timeout <- time.Now()
				}
				if mode == "yield" {
					s.state = newHarness(t).create(event.FullAccess).snapshot()
					s.state.Delegations = []event.DelegationState{state}
					// steer is folded through the same public event path as real input.
					if err := s.state.Apply(
						event.Event{
							Seq:   s.state.LastSeq + 1,
							Type:  event.TypeInput,
							Input: &event.Input{ID: "steer", Mode: event.Steer, Text: "change"},
						},
					); err != nil {
						t.Fatal(err)
					}
				}
				result := (&delegator{s: s}).waitUntil(ctx, "child", timeout)
				if !state.Terminal() {
					outcome := "wait timed out"
					if mode == "yield" {
						outcome = "wait yielded"
					}
					if mode == "cancel" {
						outcome = "wait canceled"
					}
					if !strings.Contains(result.Text, outcome) {
						t.Fatalf("outcome = %s", result.Text)
					}
				}
				if result.Failed || !strings.Contains(result.Text, "child") ||
					!strings.Contains(result.Text, "last observed status: "+status) {
					t.Fatalf("feedback = %+v", result)
				}
				if result.Facts == nil || result.Facts.Subagent == nil ||
					*result.Facts.Subagent != (event.SubagentFacts{Child: "child", Machine: "host", Status: status}) {
					t.Fatalf("facts = %+v", result.Facts)
				}
				if strings.Contains(result.Text, "recorded detail") != (status == "unreachable") {
					t.Fatalf("error evidence = %s", result.Text)
				}
				switch mode {
				case "delivered":
					if !strings.Contains(result.Text, "already delivered") ||
						strings.Contains(result.Text, "will be delivered") {
						t.Fatal(result.Text)
					}
				case "paused":
					if !strings.Contains(
						result.Text,
						"send new input to the parent session to resume delivery",
					) {
						t.Fatal(result.Text)
					}
				default:
					if !strings.Contains(result.Text, "automatically") {
						t.Fatal(result.Text)
					}
				}
				if s.state.Delegations[0] != state {
					t.Fatal("wait mutated delegation")
				}
			})
		}
	}
}

func TestDelegationWaitRejectsUnowned(t *testing.T) {
	s := &Session{}
	result := (&delegator{s: s}).existing(
		t.Context(),
		tool.Call{},
		tool.SubagentRequest{Session: "other"},
	)
	if !result.Failed || !strings.Contains(result.Text, "owned") {
		t.Fatalf("result = %+v", result)
	}
}

// observedWaitContext changes the observation exactly when select evaluates Done.
type observedWaitContext struct {
	context.Context
	observe func()
	done    <-chan struct{}
}

func (c observedWaitContext) Done() <-chan struct{} { c.observe(); return c.done }

func TestDelegationWaitRefreshesAfterWake(t *testing.T) {
	for _, reason := range []string{"timeout", "cancel"} {
		t.Run(reason, func(t *testing.T) {
			s := &Session{
				state: event.State{
					Delegations: []event.DelegationState{{Child: "child", Status: "running"}},
				},
				changed: make(chan struct{}),
			}
			timeout := make(chan time.Time, 1)
			canceled := make(chan struct{})
			var done <-chan struct{}
			if reason == "cancel" {
				close(canceled)
				done = canceled
			} else {
				timeout <- time.Now()
			}
			ctx := observedWaitContext{Context: t.Context(), done: done, observe: func() {
				s.mu.Lock()
				s.state.Delegations[0] = event.DelegationState{
					Child:   "child",
					Machine: "new-host",
					Status:  "unreachable",
					Text:    "connection lost",
				}
				s.mu.Unlock()
			}}
			result := (&delegator{s: s}).waitUntil(ctx, "child", timeout)
			if !strings.Contains(result.Text, "last observed status: unreachable") ||
				!strings.Contains(result.Text, "last recorded error: connection lost") ||
				result.Facts.Subagent.Machine != "new-host" {
				t.Fatalf("stale result: %+v", result)
			}
		})
	}
}
