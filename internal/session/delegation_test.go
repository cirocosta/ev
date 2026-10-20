package session

import (
	"context"
	"fmt"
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
			Permissions: event.FullAccess, Status: "starting", LaunchPending: true,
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

// capacityDelegate keeps every accepted child active until session shutdown.
type capacityDelegate struct{ offlineDelegate }

func (capacityDelegate) Observe(
	ctx context.Context,
	_ tool.Call,
	_ tool.SubagentRequest,
) tool.Result {
	<-ctx.Done()
	return tool.Result{Failed: true, Text: ctx.Err().Error()}
}

func TestTenConcurrentDelegations(t *testing.T) {
	h := newHarnessWith(t, capacityDelegate{})
	s := h.create(event.FullAccess)
	d := &delegator{s: s, transport: capacityDelegate{}}
	for i := 0; i < 11; i++ {
		result := d.Run(
			t.Context(),
			tool.Call{
				Session:     s.snapshot().Session.ID,
				Permissions: event.FullAccess,
				ID:          fmt.Sprintf("launch-%d", i),
			},
			tool.SubagentRequest{Task: "work"},
		)
		if result.Failed != (i == 10) {
			t.Fatalf("child %d: failed=%v: %s", i+1, result.Failed, result.Text)
		}
	}
	state := s.snapshot()
	if got := state.DelegationActive(); got != 10 {
		t.Fatalf("active=%d, want 10", got)
	}
}

type recoveryFlagDelegate struct {
	offlineDelegate
	requests []bool
	launch   bool
}

func (b *recoveryFlagDelegate) Observe(
	_ context.Context,
	c tool.Call,
	r tool.SubagentRequest,
) tool.Result {
	b.requests = append(b.requests, r.Recover)
	if len(b.requests) == 1 {
		if b.launch {
			if err := c.ChildLaunching(); err != nil {
				return delegateFailure(err)
			}
		}
	}
	if len(b.requests) < 3 {
		return tool.Result{Failed: true, Text: "unreachable"}
	}
	return tool.Result{Facts: &event.Facts{Subagent: &event.SubagentFacts{Status: event.Failed}}}
}

func TestDelegationRecoveryIntent(t *testing.T) {
	retry := followRetry
	followRetry = time.Millisecond
	defer func() { followRetry = retry }()
	for _, recovering := range []bool{false, true} {
		t.Run(fmt.Sprint(recovering), func(t *testing.T) {
			s, d, child := startOffline(t)
			b := &recoveryFlagDelegate{launch: recovering}
			d.transport = b
			state := s.snapshot()
			d.follow(*state.Delegation(child), tool.Call{Session: state.Session.ID})
			if len(b.requests) != 3 || b.requests[0] || b.requests[1] != recovering ||
				b.requests[2] != recovering {
				t.Fatalf("recovery flags: %v", b.requests)
			}
		})
	}
}
