package session

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

// step is one scripted model response.
type step func(ctx context.Context, request llm.Request, stream llm.Stream) (llm.Response, error)

// fake is a provider that plays scripted steps and records requests.
type fake struct {
	mu       sync.Mutex
	steps    []step
	requests []llm.Request
}

func (f *fake) Model() string { return "fake" }

func (f *fake) Complete(
	ctx context.Context,
	request llm.Request,
	stream llm.Stream,
) (llm.Response, error) {
	f.mu.Lock()
	f.requests = append(f.requests, request)
	if len(f.steps) == 0 {
		f.mu.Unlock()
		return llm.Response{}, errors.New("no scripted response")
	}
	next := f.steps[0]
	f.steps = f.steps[1:]
	f.mu.Unlock()
	return next(ctx, request, stream)
}

func (f *fake) request(i int) llm.Request {
	f.mu.Lock()
	defer f.mu.Unlock()
	return f.requests[i]
}

func say(text string) step {
	return func(_ context.Context, _ llm.Request, stream llm.Stream) (llm.Response, error) {
		stream.Text(text)
		return llm.Response{Message: llm.Message{Role: llm.Assistant, Text: text}}, nil
	}
}

func call(name, args string) step {
	return func(context.Context, llm.Request, llm.Stream) (llm.Response, error) {
		return llm.Response{Message: llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{{
			ID: "c-" + name, Name: name, Arguments: json.RawMessage(args),
		}}}}, nil
	}
}

// hold streams text, then signals started and waits until release or the
// turn is canceled.
func hold(text string, started chan<- struct{}, release <-chan struct{}) step {
	return func(ctx context.Context, _ llm.Request, stream llm.Stream) (llm.Response, error) {
		stream.Text(text)
		close(started)
		select {
		case <-release:
			return llm.Response{Message: llm.Message{Role: llm.Assistant, Text: text}}, nil
		case <-ctx.Done():
			return llm.Response{}, ctx.Err()
		}
	}
}

// native runs every session with ev's own loop against provider.
func native(provider llm.Provider, window int) func(event.Settings) (agent.Runtime, error) {
	return func(event.Settings) (agent.Runtime, error) {
		return agent.Native{Provider: provider, Window: window}, nil
	}
}

type harness struct {
	t       *testing.T
	manager *Manager
	model   *fake
	dir     string
}

func newHarness(t *testing.T, steps ...step) *harness {
	t.Helper()
	return newHarnessWith(t, nil, steps...)
}

// newHarnessWith is newHarness with a subagent runner.
func newHarnessWith(t *testing.T, subagents tool.AsyncSubagents, steps ...step) *harness {
	t.Helper()
	model := &fake{steps: steps}
	manager, err := NewManager(Deps{
		Dir:       filepath.Join(t.TempDir(), "sessions"),
		Runtime:   native(model, 100000),
		Subagents: subagents,
	})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = manager.Shutdown() })
	return &harness{t: t, manager: manager, model: model, dir: t.TempDir()}
}

func (h *harness) create(permissions string) *Session {
	h.t.Helper()
	return h.createChild(permissions, nil)
}

func (h *harness) createChild(permissions string, parent *event.Parent) *Session {
	h.t.Helper()
	s, err := h.manager.Create(event.NewID(), h.dir, os.Environ(), event.Settings{
		Model: "fake", Permissions: permissions,
	}, parent)
	if err != nil {
		h.t.Fatal(err)
	}
	return s
}

func submit(t *testing.T, s *Session, client, mode, text string) string {
	t.Helper()
	id := event.NewID()
	if err := s.Submit(client, event.Input{ID: id, Mode: mode, Text: text}); err != nil {
		t.Fatal(err)
	}
	return id
}

// await returns the next event of kind from sub, failing after a timeout.
func await(t *testing.T, sub *Subscription, kind string) event.Event {
	t.Helper()
	replay := sub.Replay
	sub.Replay = nil
	for _, e := range replay {
		if e.Type == kind {
			return e
		}
	}
	timeout := time.After(10 * time.Second)
	for {
		select {
		case e, ok := <-sub.C:
			if !ok {
				t.Fatalf("subscription ended waiting for %s", kind)
			}
			if e.Type == kind {
				return e
			}
		case <-timeout:
			t.Fatalf("timed out waiting for %s", kind)
		}
	}
}

func TestTurnRunsToolsAndEnds(t *testing.T) {
	h := newHarness(t, call("shell", `{"action":"run","command":"echo hello"}`), say("done"))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "say hello")
	end := await(t, sub, event.TypeTurnEnd)
	if end.TurnEnd.Status != event.Done {
		t.Fatalf("turn end = %+v", end.TurnEnd)
	}
	info := s.Info()
	if info.Status != StatusIdle || info.Title != "say hello" {
		t.Fatalf("info = %+v", info)
	}
	second := h.model.request(1).Messages
	if len(second) != 3 || !strings.Contains(second[2].Text, `"output":"hello\n"`) {
		t.Fatalf("second request = %+v", second)
	}
}

func TestSteeringJoinsTheRunningTurn(t *testing.T) {
	started, release := make(chan struct{}), make(chan struct{})
	h := newHarness(t, hold("working", started, release), say("ok, also done"))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "first")
	<-started
	submit(t, s, "a", event.Steer, "and this too")
	close(release)
	await(t, sub, event.TypeTurnEnd)
	second := h.model.request(1).Messages
	if last := second[len(second)-1]; last.Role != llm.User || last.Text != "and this too" {
		t.Fatalf("second request ends with %+v", last)
	}
	if n := countType(s, event.TypeTurnStart); n != 1 {
		t.Fatalf("%d turns, want 1", n)
	}
}

func TestQueuedInputRunsAsTheNextTurn(t *testing.T) {
	started, release := make(chan struct{}), make(chan struct{})
	h := newHarness(t, hold("one", started, release), say("two"))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "first")
	<-started
	submit(t, s, "a", event.Queue, "second")
	close(release)
	await(t, sub, event.TypeTurnEnd)
	await(t, sub, event.TypeTurnEnd)
	if n := countType(s, event.TypeTurnStart); n != 2 {
		t.Fatalf("%d turns, want 2", n)
	}
}

func TestInterruptKeepsPartialText(t *testing.T) {
	started := make(chan struct{})
	h := newHarness(t, hold("half an ans", started, nil))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "go")
	<-started
	turnID := s.snapshot().Turn
	if err := s.Interrupt("a", turnID); err != nil {
		t.Fatal(err)
	}
	end := await(t, sub, event.TypeTurnEnd)
	if end.TurnEnd.Status != event.Interrupted {
		t.Fatalf("turn end = %+v", end.TurnEnd)
	}
	state := s.snapshot()
	last := state.Messages[len(state.Messages)-1]
	if !last.Interrupted || last.Text != "half an ans" {
		t.Fatalf("last message = %+v", last)
	}
}

func TestAskModeWaitsForADecision(t *testing.T) {
	h := newHarness(t,
		call("write_file", `{"path":"a.txt","content":"x"}`),
		call("write_file", `{"path":"b.txt","content":"y"}`),
		say("done"))
	s := h.create(event.Ask)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "write")
	approval := await(t, sub, event.TypeApproval).Approval
	if !strings.Contains(approval.Effect, "a.txt") {
		t.Fatalf("approval = %+v", approval)
	}
	if err := s.Decide(
		"b",
		event.Decision{Approval: approval.ID, Approved: true},
	); !errors.Is(
		err,
		ErrNotController,
	) {
		t.Fatalf("decision from another client: %v", err)
	}
	if err := s.Decide("a", event.Decision{Approval: approval.ID, Approved: true}); err != nil {
		t.Fatal(err)
	}
	denied := await(t, sub, event.TypeApproval).Approval
	if err := s.Decide("a", event.Decision{Approval: denied.ID}); err != nil {
		t.Fatal(err)
	}
	await(t, sub, event.TypeTurnEnd)
	if _, err := os.Stat(filepath.Join(h.dir, "a.txt")); err != nil {
		t.Fatal("approved write did not happen")
	}
	if _, err := os.Stat(filepath.Join(h.dir, "b.txt")); err == nil {
		t.Fatal("denied write happened")
	}
}

func TestRetriedInputIsAcceptedOnce(t *testing.T) {
	h := newHarness(t, say("once"))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	input := event.Input{ID: event.NewID(), Mode: event.Queue, Text: "hi"}
	for range 3 {
		if err := s.Submit("a", input); err != nil {
			t.Fatal(err)
		}
	}
	await(t, sub, event.TypeTurnEnd)
	if n := countType(s, event.TypeInput); n != 1 {
		t.Fatalf("%d inputs, want 1", n)
	}
}

func TestOneControllerAtATime(t *testing.T) {
	h := newHarness(t, say("a"), say("b"))
	s := h.create(event.FullAccess)
	first := subscribe(t, s)
	submit(t, s, "a", event.Queue, "first")
	// the first client to act takes control, and attached clients hear it.
	if control := await(t, first, event.TypeControl).Control; control.Client != "a" {
		t.Fatalf("implicit claim: control = %+v", control)
	}
	err := s.Submit("b", event.Input{ID: event.NewID(), Mode: event.Queue, Text: "x"})
	if !errors.Is(err, ErrNotController) {
		t.Fatalf("second client: %v", err)
	}
	sub := subscribe(t, s)
	s.Claim("b")
	if control := await(t, sub, event.TypeControl).Control; control.Client != "b" {
		t.Fatalf("control = %+v", control)
	}
	submit(t, s, "b", event.Queue, "second")
}

func TestAReviewIsSentAsItsText(t *testing.T) {
	h := newHarness(t, say("on it"))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	review := &event.Review{Summary: "two notes", Comments: []event.Comment{
		{
			Kind: event.CommentDiff, Anchor: "diff:c1:3-4", Location: "a.go:3",
			Quote: "+x := 1", Comment: "name it",
		},
	}}
	if err := s.Submit("a", event.Input{
		ID: event.NewID(), Mode: event.Queue, Text: "ignored", Review: review,
	}); err != nil {
		t.Fatal(err)
	}
	input := await(t, sub, event.TypeInput).Input
	if input.Review == nil || input.Review.Comments[0].Anchor != "diff:c1:3-4" ||
		input.Text != review.Text() {
		t.Fatalf("input = %+v", input)
	}
	await(t, sub, event.TypeTurnEnd)
	if got := h.model.request(0).Messages; got[len(got)-1].Text != review.Text() {
		t.Fatalf("the model read %q", got[len(got)-1].Text)
	}
	err := s.Submit("a", event.Input{
		ID: event.NewID(), Mode: event.Queue, Review: &event.Review{},
	})
	if err == nil || !strings.Contains(err.Error(), "1 to 50 comments") {
		t.Fatalf("empty review: %v", err)
	}
}

// TestSubmitNamesTheInputIDFormat keeps a client that sends a short id from
// being told that the id is missing.
func TestSubmitNamesTheInputIDFormat(t *testing.T) {
	s := newHarness(t).create(event.FullAccess)
	err := s.Submit("a", event.Input{ID: "0123456789abcdef", Mode: event.Queue, Text: "x"})
	if err == nil || !strings.Contains(err.Error(), "32 lowercase hex") {
		t.Fatalf("short id: %v", err)
	}
}

func TestLoadRecoversAnUnfinishedTurn(t *testing.T) {
	h := newHarness(t)
	id := event.NewID()
	path := filepath.Join(h.manager.deps.Dir, id+".jsonl")
	writeLog(
		t,
		path,
		event.Event{Type: event.TypeSession, Session: &event.Session{ID: id, Cwd: h.dir}},
		event.Event{
			Type:  event.TypeInput,
			Input: &event.Input{ID: "i1", Mode: event.Queue, Text: "a"},
		},
		event.Event{
			Type:  event.TypeInput,
			Input: &event.Input{ID: "i2", Mode: event.Queue, Text: "b"},
		},
		event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "t1"}},
		event.Event{Type: event.TypeMessage, Message: &event.Message{
			Message: llm.Message{Role: llm.User, Text: "a"}, Input: "i1",
		}},
		event.Event{Type: event.TypeMessage, Message: &event.Message{Message: llm.Message{
			Role: llm.Assistant, ToolCalls: []llm.ToolCall{
				{ID: "c1", Name: "shell", Arguments: []byte(`{}`)},
				{
					ID:        "call_7",
					Name:      tool.SubagentTool,
					Arguments: []byte(`{"task":"x","machine":"xps"}`),
				},
			},
		}}},
	)
	// a torn write at the end of the log.
	file, err := os.OpenFile(path, os.O_WRONLY|os.O_APPEND, 0)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := file.WriteString(`{"seq":7,"ty`); err != nil {
		t.Fatal(err)
	}
	_ = file.Close()
	s, err := h.manager.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	got := s.snapshot()
	if got.Turn != "" || len(got.Queue()) != 0 || len(got.OpenCalls()) != 0 {
		t.Fatalf(
			"recovered state: turn %q queue %v open %v",
			got.Turn,
			got.Queue(),
			got.OpenCalls(),
		)
	}
	n := len(got.Messages)
	if shell := got.Messages[n-2]; !strings.Contains(shell.Text, "server restarted") {
		t.Fatalf("shell result = %+v", shell)
	}
	child := event.ChildID(id, "call_7")
	want := "the server restarted before a result was recorded; subagent " + child[:12] +
		" on xps may still run; call subagent with session=" + child + " and machine=xps to wait for it"
	if last := got.Messages[n-1]; last.Text != want {
		t.Fatalf("recovery text = %q", last.Text)
	}
}

func TestListDescribesLoadedAndStoredSessions(t *testing.T) {
	h := newHarness(t, say("hi"))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "list me")
	await(t, sub, event.TypeTurnEnd)
	if err := s.Close("a"); err != nil {
		t.Fatal(err)
	}
	other := newHarness(t)
	other.manager.deps.Dir = h.manager.deps.Dir
	infos, err := other.manager.List()
	if err != nil || len(infos) != 1 || infos[0].Title != "list me" || infos[0].Cwd != h.dir ||
		infos[0].Status != StatusClosed {
		t.Fatalf("list = %+v, %v", infos, err)
	}
}

func TestListReportsTheLastEventTimeLoadedOrNot(t *testing.T) {
	h := newHarness(t, say("hi"))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "when")
	await(t, sub, event.TypeTurnEnd)
	loaded := s.Info().Updated
	path := h.manager.path(s.Info().ID)
	// a write that is no event, and a torn line from a crash, move the
	// file's time but not the session's.
	later := time.Now().Add(time.Hour)
	if err := os.Chtimes(path, later, later); err != nil {
		t.Fatal(err)
	}
	file, err := os.OpenFile(path, os.O_APPEND|os.O_WRONLY, 0)
	if err != nil {
		t.Fatal(err)
	}
	_, _ = file.WriteString(`{"seq":99,"time":"2030-01-0`)
	_ = file.Close()
	other := newHarness(t)
	other.manager.deps.Dir = h.manager.deps.Dir
	infos, err := other.manager.List()
	if err != nil || len(infos) != 1 || !infos[0].Updated.Equal(loaded) {
		t.Fatalf("stored updated = %+v, %v; loaded %v", infos, err, loaded)
	}
}

func TestCloseStopsTheTurnAndRejectsInput(t *testing.T) {
	started := make(chan struct{})
	h := newHarness(t, hold("x", started, nil))
	s := h.create(event.FullAccess)
	submit(t, s, "a", event.Queue, "go")
	<-started
	submit(t, s, "a", event.Queue, "never runs")
	if err := s.Close("a"); err != nil {
		t.Fatal(err)
	}
	if !s.snapshot().Closed || countType(s, event.TypeDiscard) != 1 {
		t.Fatal("close did not end the session cleanly")
	}
	err := s.Submit("a", event.Input{ID: event.NewID(), Mode: event.Queue, Text: "x"})
	if !errors.Is(err, ErrClosed) {
		t.Fatalf("input after close: %v", err)
	}
}

func countType(s *Session, kind string) int {
	s.mu.Lock()
	defer s.mu.Unlock()
	n := 0
	for _, e := range s.events {
		if e.Type == kind {
			n++
		}
	}
	return n
}

func (s *Session) snapshot() event.State {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.state
}

func TestInstructionPathsStopAtHome(t *testing.T) {
	got := instructionPaths("/home/u/src/app", "/home/u", "/home/u/.ev")
	want := []string{"/home/u/.ev/AGENTS.md", "/home/u/src/AGENTS.md", "/home/u/src/app/AGENTS.md"}
	if strings.Join(got, ",") != strings.Join(want, ",") {
		t.Fatalf("paths = %v", got)
	}
	if got := instructionPaths("/srv/app", "/home/u", "/home/u/.ev"); len(got) != 4 ||
		got[1] != "/AGENTS.md" {
		t.Fatalf("outside home = %v", got)
	}
}

func TestManySessionsRunAtOnce(t *testing.T) {
	const n = 50
	steps := make([]step, 0, 2*n)
	for range n {
		steps = append(steps, call("shell", `{"action":"run","command":"echo hi"}`), say("ok"))
	}
	h := newHarness(t, steps...)
	var wg sync.WaitGroup
	for range n {
		wg.Go(func() {
			s := h.create(event.FullAccess)
			sub := subscribe(t, s)
			defer sub.Close()
			submit(t, s, "a", event.Queue, "go")
			if end := await(t, sub, event.TypeTurnEnd); end.TurnEnd.Status != event.Done {
				t.Errorf("turn end = %+v", end.TurnEnd)
			}
		})
	}
	wg.Wait()
}

func subscribe(t *testing.T, s *Session) *Subscription {
	t.Helper()
	sub, err := s.Subscribe(0, "")
	if err != nil {
		t.Fatal(err)
	}
	return sub
}

// writeLog writes events as a session log with consecutive sequence
// numbers.
func writeLog(t *testing.T, path string, events ...event.Event) {
	t.Helper()
	j, err := createJournal(path)
	if err != nil {
		t.Fatal(err)
	}
	for i, e := range events {
		e.Seq, e.Time = uint64(i+1), time.Now()
		data, err := encode(e)
		if err != nil {
			t.Fatal(err)
		}
		if err := j.write(data, false); err != nil {
			t.Fatal(err)
		}
	}
	if err := j.close(); err != nil {
		t.Fatal(err)
	}
}

func TestAFullLogStillEndsItsTurn(t *testing.T) {
	h := newHarness(t)
	id := event.NewID()
	writeLog(t, filepath.Join(h.manager.deps.Dir, id+".jsonl"),
		event.Event{Type: event.TypeSession, Session: &event.Session{ID: id, Cwd: h.dir}},
		event.Event{Type: event.TypeInput, Input: &event.Input{
			ID: "i1", Mode: event.Queue, Text: strings.Repeat("x", maxLogBytes-600),
		}},
		event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "t1"}},
		event.Event{Type: event.TypeMessage, Message: &event.Message{Message: llm.Message{
			Role:      llm.Assistant,
			ToolCalls: []llm.ToolCall{{ID: "c1", Name: "shell", Arguments: []byte(`{}`)}},
		}}},
	)
	s, err := h.manager.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	if state := s.snapshot(); state.Turn != "" || len(state.OpenCalls()) != 0 {
		t.Fatalf("turn %q open calls %v", state.Turn, state.OpenCalls())
	}
	// new input does not fit, and the refusal changes nothing.
	before := s.snapshot().LastSeq
	err = s.Submit(
		"a",
		event.Input{ID: event.NewID(), Mode: event.Queue, Text: strings.Repeat("y", 4096)},
	)
	if !errors.Is(err, errLogFull) || s.snapshot().LastSeq != before ||
		countType(s, event.TypeInput) != 1 {
		t.Fatalf("input into a full log: %v", err)
	}
}

func TestAnEmptyLogIsNotASession(t *testing.T) {
	h := newHarness(t)
	id := event.NewID()
	path := filepath.Join(h.manager.deps.Dir, id+".jsonl")
	writeLog(t, path)
	if _, err := h.manager.Get(id); !errors.Is(err, ErrNotFound) {
		t.Fatalf("get: %v", err)
	}
	if _, err := os.Stat(path); err == nil {
		t.Fatal("the empty log was kept")
	}
	if _, err := h.manager.Create(
		id,
		h.dir,
		nil,
		event.Settings{Permissions: event.FullAccess},
		nil,
	); err != nil {
		t.Fatal(err)
	}
}

func TestARetryIsAcceptedAfterATakeover(t *testing.T) {
	h := newHarness(t, say("one"))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	input := event.Input{ID: event.NewID(), Mode: event.Queue, Text: "hi"}
	if err := s.Submit("a", input); err != nil {
		t.Fatal(err)
	}
	await(t, sub, event.TypeTurnEnd)
	s.Claim("b")
	if err := s.Submit("a", input); err != nil {
		t.Fatalf("retry after a takeover: %v", err)
	}
	if err := s.Close("a"); !errors.Is(err, ErrNotController) {
		t.Fatalf("close from a client without control: %v", err)
	}
	if _, err := s.Subscribe(s.snapshot().LastSeq+1, "b"); !errors.Is(err, ErrCursor) {
		t.Fatalf("subscribe past the log: %v", err)
	}
}

// TestAFullLogDiscardsInputThatCannotStartATurn fills the log so that an
// input fits but its turn start does not: the input is discarded instead of
// retried forever.
func TestAFullLogDiscardsInputThatCannotStartATurn(t *testing.T) {
	h := newHarness(t)
	id := event.NewID()
	writeLog(t, filepath.Join(h.manager.deps.Dir, id+".jsonl"),
		event.Event{Type: event.TypeSession, Session: &event.Session{ID: id, Cwd: h.dir}},
		event.Event{Type: event.TypeInput, Input: &event.Input{
			ID: "i0", Mode: event.Queue, Text: strings.Repeat("x", maxLogBytes-700),
		}},
		event.Event{Type: event.TypeDiscard, Discard: &event.Discard{Input: "i0", Reason: "pad"}},
	)
	s, err := h.manager.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	sub, err := s.Subscribe(s.snapshot().LastSeq, "")
	if err != nil {
		t.Fatal(err)
	}
	if err := s.Submit(
		"a",
		event.Input{ID: event.NewID(), Mode: event.Queue, Text: "hi"},
	); err != nil {
		t.Fatal(err)
	}
	discard := await(t, sub, event.TypeDiscard)
	if !strings.Contains(discard.Discard.Reason, "no turn could start") {
		t.Fatalf("discard = %+v", discard.Discard)
	}
	if state := s.snapshot(); state.Turn != "" || len(state.Queue()) != 0 {
		t.Fatalf("turn %q queue %v", state.Turn, state.Queue())
	}
}

// fakeSubagents records the subagent calls it runs.
type fakeSubagents struct {
	mu       sync.Mutex
	calls    []tool.Call
	requests []tool.SubagentRequest
}

func (f *fakeSubagents) Observe(
	_ context.Context,
	call tool.Call,
	request tool.SubagentRequest,
) tool.Result {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.calls = append(f.calls, call)
	f.requests = append(f.requests, request)
	return tool.Result{
		Text:  "subagent abc on xps: done in 1s",
		Facts: &event.Facts{Subagent: &event.SubagentFacts{Status: event.Done}},
	}
}

func (f *fakeSubagents) Stop(context.Context, tool.Call, tool.SubagentRequest) tool.Result {
	return tool.Result{}
}

func (f *fakeSubagents) Machines(context.Context, tool.Call) (string, error) {
	return "xps", nil
}

func toolNames(specs []llm.ToolSpec) map[string]bool {
	names := make(map[string]bool, len(specs))
	for _, spec := range specs {
		names[spec.Name] = true
	}
	return names
}

func TestSubagentToolsNeedARunnerAndNoParent(t *testing.T) {
	cases := []struct {
		name      string
		subagents tool.AsyncSubagents
		child     bool
		want      bool
	}{
		{name: "runner", subagents: &fakeSubagents{}, want: true},
		{name: "no runner"},
		{name: "child", subagents: &fakeSubagents{}, child: true},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			h := newHarnessWith(t, c.subagents)
			var parent *event.Parent
			if c.child {
				parent = &event.Parent{Session: event.NewID(), Call: "c1"}
			}
			names := toolNames(h.createChild(event.FullAccess, parent).tools.Specs())
			if names[tool.SubagentTool] != c.want || names[tool.MachinesTool] != c.want {
				t.Fatalf("tools = %v, want subagent tools %v", names, c.want)
			}
		})
	}
}

func TestSubagentCallCarriesTheSession(t *testing.T) {
	runner := &fakeSubagents{}
	h := newHarnessWith(t, runner,
		call(tool.SubagentTool, `{"task":"run the tests","machine":"xps"}`), say("done"))
	env := []string{"EV_TEST=1"}
	s, err := h.manager.Create(event.NewID(), h.dir, env, event.Settings{
		Model: "fake", Permissions: event.FullAccess,
	}, nil)
	if err != nil {
		t.Fatal(err)
	}
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "delegate")
	await(t, sub, event.TypeTurnEnd)
	for {
		s.mu.Lock()
		done := s.state.Delegations[0].Terminal()
		changed := s.changed
		s.mu.Unlock()
		if done {
			break
		}
		<-changed
	}
	runner.mu.Lock()
	defer runner.mu.Unlock()
	if len(runner.calls) != 1 {
		t.Fatalf("calls = %+v", runner.calls)
	}
	got := runner.calls[0]
	if got.ID != "c-subagent" || got.Session != s.Info().ID || got.Dir != h.dir ||
		got.Permissions != event.FullAccess || strings.Join(got.Env, ",") != "EV_TEST=1" {
		t.Fatalf("call = %+v", got)
	}
	want := tool.SubagentRequest{Task: "run the tests", Machine: "xps"}
	if runner.requests[0] != want {
		t.Fatalf("request = %+v", runner.requests[0])
	}
	second := h.model.request(1).Messages
	if !strings.Contains(second[len(second)-1].Text, "scheduled") &&
		!strings.Contains(second[len(second)-1].Text, "subagent abc on xps: done") {
		t.Fatalf("second request = %+v", second)
	}
}

func TestConfigureSwitchesTheModelForTheNextTurn(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	change := event.Change{Model: "gpt-6-luna", Effort: "high"}
	if err := s.Configure("a", change); err != nil {
		t.Fatal(err)
	}
	// the same settings again record nothing.
	if err := s.Configure("a", change); err != nil {
		t.Fatal(err)
	}
	if n := countType(s, event.TypeSettings); n != 1 {
		t.Fatalf("%d settings events, want 1", n)
	}
	s.mu.Lock()
	got := s.state.Session.Settings
	s.mu.Unlock()
	if got.Model != "gpt-6-luna" || got.Effort != "high" || got.Permissions != event.FullAccess {
		t.Fatalf("settings = %+v", got)
	}
	if err := s.Configure("b", event.Change{Model: "x"}); !errors.Is(err, ErrNotController) {
		t.Fatalf("another client: %v", err)
	}
}

func TestInfoCarriesPlanProgress(t *testing.T) {
	h := newHarness(t,
		call(tool.PlanTool, `{"title":"Ship","steps":[{"text":"build","status":"done"},`+
			`{"text":"test","status":"in_progress"},{"text":"tag","status":"pending"}]}`),
		say("done"),
	)
	s := h.create(event.FullAccess)
	if s.Info().Plan != nil {
		t.Fatal("a new session has a plan")
	}
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "ship it")
	await(t, sub, event.TypeTurnEnd)
	want := PlanProgress{Title: "Ship", Done: 1, Total: 3, Current: "test", Steps: []event.Step{
		{Text: "build", Status: event.StepDone},
		{Text: "test", Status: event.StepInProgress},
		{Text: "tag", Status: event.StepPending},
	}}
	if got := s.Info().Plan; got == nil || !reflect.DeepEqual(*got, want) {
		t.Fatalf("plan = %+v", got)
	}
	data, err := json.Marshal(s.Info())
	if err != nil {
		t.Fatal(err)
	}
	var listing struct {
		Plan struct {
			Steps []event.Step `json:"steps"`
		} `json:"plan"`
	}
	if err := json.Unmarshal(data, &listing); err != nil {
		t.Fatal(err)
	}
	if len(listing.Plan.Steps) != 3 {
		t.Fatalf("listing steps = %+v, want three folded steps", listing.Plan.Steps)
	}
}

func TestInfoPlanStepsAreIsolated(t *testing.T) {
	h := newHarness(
		t,
		call(
			tool.PlanTool,
			`{"title":"First","steps":[{"text":"original","status":"in_progress"}]}`,
		),
		say("ready"),
		call(
			tool.PlanTool,
			`{"title":"Second","steps":[{"text":"replacement","status":"done"}]}`,
		),
		say("done"),
	)
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "start")
	await(t, sub, event.TypeTurnEnd)
	earlier := s.Info().Plan
	returned := s.Info().Plan
	returned.Steps[0] = event.Step{Text: "mutated", Status: event.StepDone}
	if got := s.Info().Plan.Steps[0]; got.Text != "original" || got.Status != event.StepInProgress {
		t.Fatalf("returned steps mutated folded plan: %+v", got)
	}
	submit(t, s, "a", event.Queue, "replace")
	await(t, sub, event.TypeTurnEnd)
	if got := s.Info().Plan; got.Title != "Second" || got.Steps[0].Text != "replacement" {
		t.Fatalf("replacement plan = %+v", got)
	}
	if earlier.Title != "First" || earlier.Steps[0].Text != "original" ||
		earlier.Steps[0].Status != event.StepInProgress {
		t.Fatalf("earlier listing changed: %+v", earlier)
	}
}
