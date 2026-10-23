package session

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

func peerTurn(t *testing.T, s *Session) context.Context {
	t.Helper()
	s.mu.Lock()
	id, turn := s.state.Session.ID, event.NewID()
	err := s.appendLocked(
		event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: turn}},
	)
	s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	return tool.WithCall(t.Context(), tool.Call{Session: id, Turn: turn, ID: "test-call"})
}

func peerChild(t *testing.T, h *harness, parent *Session, call string) *Session {
	t.Helper()
	id := event.ChildID(parent.Info().ID, call)
	parent.mu.Lock()
	err := parent.appendLocked(
		event.Event{Type: event.TypeDelegation, Delegation: &event.Delegation{
			Action:      "start",
			Child:       id,
			Call:        call,
			Task:        "bounded task",
			Permissions: event.FullAccess,
			Status:      "starting",
		}},
	)
	parent.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	child, err := h.manager.Create(
		id,
		h.dir,
		os.Environ(),
		event.Settings{Model: "fake", Permissions: event.FullAccess},
		&event.Parent{Session: parent.Info().ID, Call: call},
	)
	if err != nil {
		t.Fatal(err)
	}
	return child
}

func approvePeers(ctx context.Context, approve bool, count *int) context.Context {
	call := tool.CallFrom(ctx)
	call.Confirm = func(context.Context, llm.ToolCall, string) (bool, error) { *count++; return approve, nil }
	return tool.WithCall(ctx, call)
}

func TestPassiveSessionReadPreservesInterruptedTornLog(t *testing.T) {
	h := newHarness(t)
	id := event.NewID()
	path := h.manager.path(id)
	writeLog(
		t,
		path,
		event.Event{Type: event.TypeSession, Session: &event.Session{ID: id, Cwd: h.dir}},
		event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "interrupted"}},
		event.Event{
			Type: event.TypeMessage,
			Message: &event.Message{
				Message: llm.Message{
					Role: llm.Assistant,
					Text: "public answer",
					Replay: &llm.Replay{
						Model: "private",
						Items: []json.RawMessage{json.RawMessage(`{"secret":"private-reasoning"}`)},
					},
				},
			},
		},
	)
	file, err := os.OpenFile(path, os.O_APPEND|os.O_WRONLY, 0)
	if err != nil {
		t.Fatal(err)
	}
	_, err = file.WriteString(`{"seq":4,"type":"message"`)
	if err != nil {
		t.Fatal(err)
	}
	_ = file.Close()
	before, _ := os.ReadFile(path)
	out, err := h.manager.QuerySession(
		t.Context(),
		tool.SessionQuery{Action: "read", Target: event.SessionAddress{Session: id}},
	)
	if err != nil {
		t.Fatal(err)
	}
	after, _ := os.ReadFile(path)
	data, _ := json.Marshal(out)
	if string(before) != string(after) || len(h.manager.Loaded()) != 0 || len(out.Records) != 1 ||
		strings.Contains(
			string(data),
			"private-reasoning",
		) || out.Records[0].Text != "public answer" {
		t.Fatalf("read recovered, loaded or leaked replay: %s", data)
	}
}

func TestProjectionCursorSkipsPrivateEventsAndBoundsText(t *testing.T) {
	address := event.SessionAddress{Session: event.NewID(), Machine: "local"}
	events := []event.Event{
		{Seq: 1, Type: event.TypeSession},
		{
			Seq:  2,
			Type: event.TypeMessage,
			Message: &event.Message{
				Message: llm.Message{Role: llm.User, Text: strings.Repeat("界", 4000)},
			},
		},
		{Seq: 3, Type: event.TypeMemory},
		{Seq: 4, Type: event.TypeCompact},
		{
			Seq:     5,
			Type:    event.TypeMessage,
			Message: &event.Message{Message: llm.Message{Role: llm.Assistant, Text: "next"}},
		},
		{Seq: 6, Type: event.TypeModelContext},
	}
	first, next, more := projectRecords(events, 0, 1, address)
	if len(first) != 1 || !first[0].Truncated || len(first[0].Text) > 4096 || next != 4 || !more {
		t.Fatalf("first page: %+v %d %v", first, next, more)
	}
	second, next, more := projectRecords(events, next, 1, address)
	if len(second) != 1 || second[0].Ref.Seq != 5 || next != 6 || more {
		t.Fatalf("second page: %+v %d %v", second, next, more)
	}
}

func TestSessionTreeAccessAndUnrelatedDenial(t *testing.T) {
	h := newHarness(t)
	parent := h.create(event.FullAccess)
	child, sibling := peerChild(t, h, parent, "one"), peerChild(t, h, parent, "two")
	other := h.create(event.FullAccess)
	ctx := peerTurn(t, child)
	count := 0
	ctx = approvePeers(ctx, false, &count)
	for _, target := range []*Session{parent, sibling} {
		if _, err := child.sessionTool(
			ctx,
			tool.SessionRequest{Action: "read", Session: target.Info().ID},
		); err != nil {
			t.Fatal(err)
		}
	}
	if count != 0 {
		t.Fatal("verified tree prompted")
	}
	if _, err := child.sessionTool(
		ctx,
		tool.SessionRequest{Action: "read", Session: other.Info().ID},
	); err == nil ||
		!strings.Contains(err.Error(), "denied") {
		t.Fatalf("unrelated read: %v", err)
	}
	if count != 1 {
		t.Fatal("unrelated read bypassed required approval")
	}
	if _, err := child.sessionTool(
		ctx,
		tool.SessionRequest{Action: "list", Scope: "all"},
	); err == nil {
		t.Fatal("broad listing bypassed approval")
	}
	if count != 2 {
		t.Fatal("broad listing did not prompt")
	}
}

func TestUnverifiedParentAndSharedCwdDoNotGrantAccess(t *testing.T) {
	h := newHarness(t)
	parent, other := h.create(event.FullAccess), h.create(event.FullAccess)
	child := h.createChild(
		event.FullAccess,
		&event.Parent{Session: parent.Info().ID, Call: "unrecorded"},
	)
	ctx := peerTurn(t, child)
	for _, target := range []*Session{parent, other} {
		if _, err := child.sessionTool(
			ctx,
			tool.SessionRequest{Action: "read", Session: target.Info().ID},
		); err == nil {
			t.Fatal("unverified relationship granted access")
		}
	}
}

func TestSessionSendFiveChildrenDoesNotWakeOrClaimAndRetriesOnce(t *testing.T) {
	h := newHarness(t, say("received"))
	parent := h.create(event.FullAccess)
	var children []*Session
	var recipients []event.SessionAddress
	for i := range 5 {
		child := peerChild(t, h, parent, fmt.Sprint(i))
		child.Claim("human")
		children = append(children, child)
		recipients = append(recipients, event.SessionAddress{Session: child.Info().ID})
	}
	ctx := peerTurn(t, parent)
	r := tool.SessionRequest{
		Action:     "send",
		Recipients: recipients,
		Key:        "contract-v2",
		Text:       "the contract changed",
	}
	for range 2 {
		if _, err := parent.sessionTool(ctx, r); err != nil {
			t.Fatal(err)
		}
	}
	for _, child := range children {
		state := child.snapshot()
		if len(state.Inbox) != 1 || state.Inbox[0].Delivered || state.Turn != "" ||
			len(state.Queue()) != 0 ||
			child.Info().Controller != "human" {
			t.Fatalf("send changed runtime: %+v", state)
		}
	}
	child := children[0]
	sub := subscribe(t, child)
	submit(t, child, "human", event.Queue, "continue")
	await(t, sub, event.TypeTurnEnd)
	state := child.snapshot()
	if !state.Inbox[0].Delivered {
		t.Fatal("mail not delivered on user turn")
	}
	if countType(child, event.TypeTurnStart) != 1 {
		t.Fatal("mail spawned extra work")
	}
	r.Text = "different content"
	if _, err := parent.sessionTool(
		ctx,
		r,
	); err == nil ||
		!strings.Contains(err.Error(), "different content") {
		t.Fatalf("conflicting retry not diagnosed: %v", err)
	}
}

func TestMailAppendToStoredInterruptedSessionDoesNotRecoverOrLoad(t *testing.T) {
	h := newHarness(t)
	id := event.NewID()
	writeLog(
		t,
		h.manager.path(id),
		event.Event{Type: event.TypeSession, Session: &event.Session{ID: id, Cwd: h.dir}},
		event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "unfinished"}},
	)
	mail := event.Mail{
		From: event.SessionAddress{Session: event.NewID(), Machine: h.manager.deps.machine()},
		To:   event.SessionAddress{Session: id, Machine: h.manager.deps.machine()},
		Turn: "t",
		Call: "c",
		Key:  "k",
		Text: "later",
	}
	mail.ID = mail.ReceiptID()
	mail.Context = mail.ModelText()
	for range 2 {
		if _, err := h.manager.receiveMail(mail); err != nil {
			t.Fatal(err)
		}
	}
	events, loaded, err := h.manager.passiveEvents(t.Context(), id)
	if err != nil {
		t.Fatal(err)
	}
	if loaded || len(h.manager.Loaded()) != 0 || len(events) != 3 ||
		events[2].Type != event.TypeMail {
		t.Fatalf("send recovered/loaded: %+v", events)
	}
	var state event.State
	for _, e := range events {
		if err := state.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	if state.Turn != "unfinished" || len(state.Inbox) != 1 {
		t.Fatal("interrupted runtime changed")
	}
}

func TestSessionSendVerifiesEvidenceBeforeSharing(t *testing.T) {
	h := newHarness(t)
	parent := h.create(event.FullAccess)
	child := peerChild(t, h, parent, "worker")
	ctx := peerTurn(t, parent)
	parent.mu.Lock()
	err := parent.appendLocked(
		event.Event{
			Type: event.TypeMessage,
			Message: &event.Message{
				Message: llm.Message{Role: llm.Tool, Text: "test: PASS", ToolCallID: "test"},
			},
		},
	)
	parent.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	read, err := h.manager.QuerySession(
		t.Context(),
		tool.SessionQuery{Action: "read", Target: event.SessionAddress{Session: parent.Info().ID}},
	)
	if err != nil {
		t.Fatal(err)
	}
	ref := read.Records[0].Ref
	r := tool.SessionRequest{
		Action:     "send",
		Recipients: []event.SessionAddress{{Session: child.Info().ID}},
		Key:        "evidence",
		Text:       "check this result",
		Evidence:   []event.EvidenceRef{ref},
	}
	if _, err := parent.sessionTool(ctx, r); err != nil {
		t.Fatal(err)
	}
	if got := child.snapshot().Inbox[0].Evidence; len(got) != 1 || got[0].Text != "test: PASS" ||
		got[0].Ref != ref {
		t.Fatalf("evidence: %+v", got)
	}
	r.Key = "tampered"
	r.Evidence[0].Digest = strings.Repeat("0", 64)
	if _, err := parent.sessionTool(ctx, r); err == nil {
		t.Fatal("tampered reference accepted")
	}
	if len(child.snapshot().Inbox) != 1 {
		t.Fatal("tampered evidence sent")
	}
}

func TestFullAccessUnrelatedReadWaitsForRealApproval(t *testing.T) {
	h := newHarness(t)
	other := h.create(event.FullAccess)
	h.model.steps = []step{
		call("session_read", fmt.Sprintf(`{"session":%q}`, other.Info().ID)),
		say("denied"),
	}
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "human", event.Queue, "inspect other")
	approval := await(t, sub, event.TypeApproval).Approval
	if approval.Tool != "session_read" || !strings.Contains(approval.Effect, other.Info().ID) {
		t.Fatalf("approval: %+v", approval)
	}
	if err := s.Decide(
		"human",
		event.Decision{Approval: approval.ID, Approved: false},
	); err != nil {
		t.Fatal(err)
	}
	await(t, sub, event.TypeTurnEnd)
	if !strings.Contains(h.model.request(1).Messages[2].Text, "denied") {
		t.Fatal("denial missing from tool result")
	}
}

func TestSessionAttentionDoesNotConsumeOrPollShellOutput(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	ctx := peerTurn(t, s)
	first, err := s.sessionTool(ctx, tool.SessionRequest{Action: "attention"})
	if err != nil {
		t.Fatal(err)
	}
	second, err := s.sessionTool(ctx, tool.SessionRequest{Action: "attention"})
	if err != nil {
		t.Fatal(err)
	}
	a, _ := json.Marshal(first)
	b, _ := json.Marshal(second)
	if string(a) != string(b) {
		t.Fatal("attention consumed state")
	}
	if _, err := s.sessionTool(
		context.Background(),
		tool.SessionRequest{Action: "self"},
	); err == nil {
		t.Fatal("stale caller accepted")
	}
}

// remoteSessionFixture routes only explicitly named servers and can lose a send
// response after durable acceptance, exercising nontransactional fan-out.
type remoteSessionFixture struct {
	peers map[string]*Manager
	lose  bool
}

func (f *remoteSessionFixture) QuerySession(
	ctx context.Context,
	q tool.SessionQuery,
) (tool.SessionReply, error) {
	m := f.peers[q.Target.Machine]
	if m == nil {
		return tool.SessionReply{}, errors.New("machine offline")
	}
	out, err := m.QuerySession(ctx, q)
	if q.Action == "send" && f.lose {
		f.lose = false
		return tool.SessionReply{}, errors.New("response lost after receipt")
	}
	return out, err
}

func TestRemoteTreeVerificationAndLostResponseRetry(t *testing.T) {
	a, b := newHarness(t), newHarness(t)
	a.manager.deps.Machine = "alpha"
	b.manager.deps.Machine = "beta"
	transport := &remoteSessionFixture{
		peers: map[string]*Manager{"alpha": a.manager, "beta": b.manager},
		lose:  true,
	}
	a.manager.deps.Sessions = transport
	b.manager.deps.Sessions = transport
	parent := a.create(event.FullAccess)
	id := event.ChildID(parent.Info().ID, "remote")
	parent.mu.Lock()
	err := parent.appendLocked(
		event.Event{
			Type: event.TypeDelegation,
			Delegation: &event.Delegation{
				Action:      "start",
				Child:       id,
				Call:        "remote",
				Machine:     "beta",
				Task:        "work",
				Status:      "starting",
				Permissions: event.FullAccess,
			},
		},
	)
	parent.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	child, err := b.manager.Create(
		id,
		b.dir,
		nil,
		event.Settings{Model: "fake", Permissions: event.FullAccess},
		&event.Parent{Session: parent.Info().ID, Machine: "alpha", Call: "remote"},
	)
	if err != nil {
		t.Fatal(err)
	}
	ctx := peerTurn(t, parent)
	r := tool.SessionRequest{
		Action: "send",
		Recipients: []event.SessionAddress{
			{Machine: "beta", Session: id},
			{Machine: "offline", Session: event.NewID()},
		},
		Key:  "retry",
		Text: "update",
	}
	first, err := parent.sessionTool(ctx, r)
	if err != nil {
		t.Fatal(err)
	}
	data, _ := json.Marshal(first)
	if !strings.Contains(string(data), `"status":"unknown"`) ||
		!strings.Contains(string(data), `"status":"rejected"`) {
		t.Fatalf("partial outcomes: %s", data)
	}
	second, err := parent.sessionTool(ctx, r)
	if err != nil {
		t.Fatal(err)
	}
	data, _ = json.Marshal(second)
	if !strings.Contains(string(data), `"duplicate":true`) || len(child.snapshot().Inbox) != 1 {
		t.Fatalf("retry duplicated: %s", data)
	}
	childCtx := peerTurn(t, child)
	if _, err := child.sessionTool(
		childCtx,
		tool.SessionRequest{Action: "read", Machine: "alpha", Session: parent.Info().ID},
	); err != nil {
		t.Fatal(err)
	}
}
