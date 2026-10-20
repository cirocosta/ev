package session

import (
	"context"
	"fmt"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

type delegationObservation struct {
	call     tool.Call
	request  tool.SubagentRequest
	canceled chan struct{}
	release  chan tool.Result
	exited   chan struct{}
}

type recoveryDelegate struct {
	observations chan delegationObservation
	stops        atomic.Int32
	stopped      atomic.Pointer[delegationObservation]
}

func newRecoveryDelegate() *recoveryDelegate {
	return &recoveryDelegate{observations: make(chan delegationObservation, 16)}
}

func (*recoveryDelegate) Machines(context.Context, tool.Call) (string, error) { return "", nil }
func (d *recoveryDelegate) Stop(
	_ context.Context,
	c tool.Call,
	r tool.SubagentRequest,
) tool.Result {
	d.stopped.Store(&delegationObservation{call: c, request: r})
	d.stops.Add(1)
	return tool.Result{}
}

func (d *recoveryDelegate) Observe(
	ctx context.Context,
	c tool.Call,
	r tool.SubagentRequest,
) tool.Result {
	o := delegationObservation{
		c,
		r,
		make(chan struct{}),
		make(chan tool.Result, 1),
		make(chan struct{}),
	}
	defer close(o.exited)
	d.observations <- o
	select {
	case result := <-o.release:
		return result
	case <-ctx.Done():
		close(o.canceled)
		return tool.Result{Failed: true, Text: "observer detached"}
	}
}

func awaitObservation(t *testing.T, d *recoveryDelegate) delegationObservation {
	t.Helper()
	select {
	case o := <-d.observations:
		return o
	case <-time.After(10 * time.Second):
		t.Fatal("observer did not start")
		return delegationObservation{}
	}
}

func TestDelegationShutdownDetachesAndJoinsObservers(t *testing.T) {
	d := newRecoveryDelegate()
	h := newHarnessWith(t, d, call(tool.SubagentTool, `{"task":"keep working"}`), say("scheduled"))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "delegate")
	o := awaitObservation(t, d)
	await(t, sub, event.TypeTurnEnd)
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	select {
	case <-o.canceled:
	default:
		t.Fatal("shutdown did not detach observer")
	}
	select {
	case <-o.exited:
	default:
		t.Fatal("shutdown returned before observer exited")
	}
	if d.stops.Load() != 0 {
		t.Fatal("shutdown canceled or relaunched child")
	}
	state := s.snapshot()
	child := state.Delegation(event.ChildID(state.Session.ID, o.call.ID))
	if child == nil || child.Terminal() || child.Delivered {
		t.Fatalf("shutdown changed child result: %+v", child)
	}
}

func TestDelegationRecoveryPausesUntilInputAndDeliversOnce(t *testing.T) {
	d := newRecoveryDelegate()
	h := newHarnessWith(
		t,
		d,
		call(tool.SubagentTool, `{"task":"original task","machine":"xps","cwd":"/original"}`),
		say("scheduled"),
	)
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "delegate")
	original := awaitObservation(t, d)
	await(t, sub, event.TypeTurnEnd)
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}

	recovered := newHarnessWith(t, d, say("result received"), say("still received"))
	recovered.manager.deps.Dir = h.manager.deps.Dir
	s, err := recovered.manager.Get(s.Info().ID)
	if err != nil {
		t.Fatal(err)
	}
	observed := awaitObservation(t, d)
	if original.request.Recover || observed.request.Recover {
		t.Fatal("launch and recovered observation must have distinct recovery intent")
	}
	original.request.Recover = false
	if observed.call.ID != original.call.ID || observed.call.Session != original.call.Session ||
		observed.call.Permissions != original.call.Permissions ||
		observed.request != original.request {
		t.Fatalf(
			"recovered intent changed: call=%+v request=%+v; original call=%+v request=%+v",
			observed.call,
			observed.request,
			original.call,
			original.request,
		)
	}
	state := s.snapshot()
	childID := event.ChildID(state.Session.ID, original.call.ID)
	if child := state.Delegation(childID); child == nil || !child.Paused || child.Terminal() {
		t.Fatalf("unfinished delegation not paused: %+v", child)
	}
	sub = subscribe(t, s)
	sub.Replay = nil
	observed.release <- tool.Result{Text: "unique recovered result", Facts: &event.Facts{Subagent: &event.SubagentFacts{Status: event.Done}}}
	await(t, sub, event.TypeDelegation)
	state = s.snapshot()
	if child := state.Delegation(childID); !child.Terminal() || !child.Paused || child.Delivered {
		t.Fatalf("recovered completion = %+v", child)
	}
	if state.Turn != "" || countType(s, event.TypeTurnStart) != 1 {
		t.Fatal("recovered completion started parent turn")
	}
	recovered.model.mu.Lock()
	requests := len(recovered.model.requests)
	recovered.model.mu.Unlock()
	if requests != 0 {
		t.Fatalf("completion made %d model requests without input", requests)
	}

	submit(t, s, "a", event.Queue, "resume")
	await(t, sub, event.TypeTurnEnd)
	state = s.snapshot()
	if child := state.Delegation(childID); child.Paused || !child.Delivered {
		t.Fatalf("input did not resume and deliver: %+v", child)
	}
	submit(t, s, "a", event.Queue, "another turn")
	await(t, sub, event.TypeTurnEnd)
	for i := range 2 {
		count := 0
		for _, message := range recovered.model.request(i).Messages {
			if strings.Contains(message.Text, "unique recovered result") {
				count++
			}
		}
		if count != 1 {
			t.Fatalf("request %d contains result %d times", i, count)
		}
	}
	deliveries := 0
	s.mu.Lock()
	for _, e := range s.events {
		if e.Message != nil && e.Message.Delegation == childID {
			deliveries++
		}
	}
	s.mu.Unlock()
	if deliveries != 1 {
		t.Fatalf("result delivered %d times", deliveries)
	}
	if d.stops.Load() != 0 {
		t.Fatal("recovery canceled or synchronously relaunched child")
	}
}

func TestDelegationActiveLimitAcrossTurns(t *testing.T) {
	d := newRecoveryDelegate()
	var steps []step
	for range tool.MaxSubagents + 1 {
		steps = append(
			steps,
			func(ctx context.Context, r llm.Request, stream llm.Stream) (llm.Response, error) {
				response, err := call(tool.SubagentTool, `{"task":"stay active"}`)(ctx, r, stream)
				response.Message.ToolCalls[0].ID = event.NewID()
				return response, err
			},
			say("scheduled"),
		)
	}
	h := newHarnessWith(t, d, steps...)
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	for range tool.MaxSubagents {
		submit(t, s, "a", event.Queue, "delegate")
		awaitObservation(t, d)
		await(t, sub, event.TypeTurnEnd)
	}
	submit(t, s, "a", event.Queue, "one too many")
	await(t, sub, event.TypeTurnEnd)
	state := s.snapshot()
	if len(state.Delegations) != tool.MaxSubagents ||
		state.DelegationActive() != tool.MaxSubagents {
		t.Fatalf("cross-turn limit not enforced: %+v", state.Delegations)
	}
	messages := h.model.request(2*tool.MaxSubagents + 1).Messages
	result := messages[len(messages)-1]
	if result.Role != llm.Tool ||
		!strings.Contains(result.Text, "children may be active; wait for one") {
		t.Fatalf("missing actionable limit result: %+v", result)
	}
	select {
	case o := <-d.observations:
		t.Fatalf("over-limit child observed: %+v", o.request)
	default:
	}
}

// closing a parent stops its running children: nobody would receive
// their results.
func TestDelegationCloseStopsChildren(t *testing.T) {
	d := newRecoveryDelegate()
	h := newHarnessWith(t, d, call(tool.SubagentTool, `{"task":"keep working"}`), say("scheduled"))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "delegate")
	o := awaitObservation(t, d)
	await(t, sub, event.TypeTurnEnd)
	if err := s.Close("a"); err != nil {
		t.Fatal(err)
	}
	<-o.exited
	if n := d.stops.Load(); n != 1 {
		t.Fatalf("close stopped %d children", n)
	}
	stopped := d.stopped.Load()
	if stopped == nil || stopped.request.Session != event.ChildID(s.Info().ID, o.call.ID) ||
		stopped.call.ID != o.call.ID || stopped.call.Permissions != event.FullAccess {
		t.Fatalf("stopped %+v", stopped)
	}
}

func TestDelegationRecoveryAfterLaunchCommit(t *testing.T) {
	d := newRecoveryDelegate()
	h := newHarnessWith(
		t,
		d,
		call(tool.SubagentTool, `{"task":"work","machine":"kubernetes/test/workers"}`),
		say("scheduled"),
	)
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "delegate")
	original := awaitObservation(t, d)
	if original.request.Recover {
		t.Fatal("new intent recovering")
	}
	if err := original.call.ChildLaunching(); err != nil {
		t.Fatal(err)
	}
	await(t, sub, event.TypeTurnEnd)
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	recovered := newHarnessWith(t, d)
	recovered.manager.deps.Dir = h.manager.deps.Dir
	if _, err := recovered.manager.Get(s.Info().ID); err != nil {
		t.Fatal(err)
	}
	observed := awaitObservation(t, d)
	if !observed.request.Recover {
		t.Fatal("durable launch lost on restart")
	}
}

// failedLaunchFile rejects the write without adding bytes to the journal.
type failedLaunchFile struct {
	journalFile
	err error
}

func (f failedLaunchFile) Write([]byte) (int, error) { return 0, f.err }

func TestDelegationLaunchWriteFailure(t *testing.T) {
	d := newRecoveryDelegate()
	h := newHarnessWith(t, d, call(tool.SubagentTool, `{"task":"work"}`), say("scheduled"))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "delegate")
	observed := awaitObservation(t, d)
	await(t, sub, event.TypeTurnEnd)
	failure := fmt.Errorf("injected launch write failure")
	s.mu.Lock()
	path := s.journal.path
	s.journal.file = failedLaunchFile{s.journal.file, failure}
	s.mu.Unlock()
	if err := observed.call.ChildLaunching(); err != failure {
		t.Fatalf("launch error = %v", err)
	}
	s.mu.Lock()
	launched := s.state.Delegation(event.ChildID(observed.call.Session, observed.call.ID)).Launched
	s.mu.Unlock()
	if !launched {
		t.Fatal("test must exercise fold before failed write")
	}
	if err := observed.call.ChildLaunching(); err != failure {
		t.Fatalf("broken session acknowledged launch: %v", err)
	}
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	j, events, err := openJournal(path)
	if err != nil {
		t.Fatal(err)
	}
	defer func() {
		if err := j.close(); err != nil {
			t.Error(err)
		}
	}()
	var state event.State
	for _, e := range events {
		if err := state.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	if state.Delegation(event.ChildID(state.Session.ID, observed.call.ID)).Launched {
		t.Fatal("reload committed absent launch")
	}
}
