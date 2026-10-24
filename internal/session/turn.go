package session

import (
	"context"
	"errors"
	"fmt"
	"reflect"
	"time"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/mark"
	"github.com/cirocosta/ev/internal/tool"
)

// errRestarted ends the turns that a server stop or crash left open.
var errRestarted = errors.New("the server restarted during this turn")

// startTurnLocked opens a turn that delivers the first queued input. The
// turn runs on its own goroutine.
func (s *Session) startTurnLocked() {
	queue := s.state.Queue()
	if s.state.AsideClosing || s.state.Paused != "" || s.closing || s.broken != nil || s.saving ||
		(len(queue) == 0 && !s.state.DelegationPending()) {
		return
	}
	id := event.NewID()
	err := s.appendLocked(
		event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: id}},
	)
	if err != nil {
		// no turn can start, so queued input would wait forever.
		_ = s.discardLocked("no turn could start: " + err.Error())
		return
	}
	_, err = s.deliverMailLocked()
	if err == nil {
		err = s.deliverTurnLocked(queue)
	}
	ctx, cancel := context.WithCancel(context.Background())
	s.cancel = cancel
	s.turns.Add(1)
	go s.runTurn(ctx, id, err)
}

func (s *Session) deliverLocked(input event.Input) error {
	return s.appendLocked(event.Event{Type: event.TypeMessage, Message: &event.Message{
		Message: llm.Message{Role: llm.User, Text: input.Text, Attachments: input.Attachments},
		Input:   input.ID,
	}})
}

func (s *Session) runTurn(ctx context.Context, id string, err error) {
	defer s.turns.Done()
	var usage llm.Usage
	if err == nil {
		usage, err = s.loop(ctx)
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	s.cancel = nil
	// retain usage and streamed text until an explicit send repairs storage.
	if s.recovery != nil {
		s.recovery.usage = usage
		return
	}
	_ = s.endTurnLocked(id, usage, err)
	if s.recovery != nil {
		s.recovery.usage = usage
		return
	}
	if s.state.Session.Aside != nil {
		_ = s.finishAsideLocked()
		s.startTurnLocked()
		return
	}
	s.startTurnLocked()
	s.afterTurnLocked()
}

// loop runs the turn with the runtime of the session's settings and
// turns a panic into an error, so that one session cannot take the
// server down.
func (s *Session) loop(ctx context.Context) (usage llm.Usage, err error) {
	defer func() {
		if r := recover(); r != nil {
			err = fmt.Errorf("internal error: %v", r)
		}
	}()
	// every turn checks the workspace, not only one that input started: a
	// queued input or a subagent result may start it long after.
	if err := s.verifyWorkspace(); err != nil {
		return usage, err
	}
	s.mu.Lock()
	id := s.state.Turn
	info := s.state.Session
	settings := info.Settings
	s.mu.Unlock()
	runtime, err := s.deps.Runtime(settings)
	if err != nil {
		return usage, err
	}
	if info.Aside != nil {
		return s.runAside(ctx, runtime, info, id)
	}
	tools, closeTools := s.turnTools(info)
	defer closeTools()
	host := &turn{s: s, id: id, settings: &settings}
	call := tool.Call{
		Session:       info.ID,
		Turn:          id,
		Dir:           info.Cwd,
		Permissions:   settings.Permissions,
		Env:           s.env,
		PutBlob:       s.PutBlob,
		Browser:       &s.browser,
		Computer:      &s.computer,
		ChildActivity: s.childReporter(ctx, id),
		Confirm:       host.Confirm,
	}
	if info.Parent == nil {
		call.Ask = host.Ask
	}
	if s.deps.Memory != nil {
		call.SessionFacts, call.Project = s.sessionFacts, s.project
	}
	return runtime.Run(tool.WithCall(ctx, call), agent.Turn{
		Host:          host,
		Session:       info,
		Env:           s.env,
		Blob:          s.blobs.get,
		Prepare:       host.prepare,
		Tools:         tools,
		Instructions:  s.deps.instructions(info),
		CapturePrompt: s.capturePrompt(id, settings),
	})
}

// endTurnLocked closes turn id: it saves interrupted text, answers tool
// calls that have no result, withdraws a waiting approval or question, and
// records how
// the turn ended. Recovery after a restart uses the same steps. These
// events may use the log's headroom, so that a full log still ends.
func (s *Session) endTurnLocked(id string, usage llm.Usage, cause error) error {
	if s.broken != nil {
		return s.broken
	}
	if err := s.closeCallsLocked(cause); err != nil {
		return err
	}
	if err := s.savePartialLocked(); err != nil {
		return err
	}
	if err := s.withdrawWaitersLocked(); err != nil {
		return err
	}
	end := event.TurnEnd{ID: id, Status: event.Done, Usage: usage}
	switch {
	case errors.Is(cause, errRestarted), errors.Is(cause, context.Canceled):
		end.Status = event.Interrupted
	case cause != nil:
		end.Status, end.Error = event.Failed, cause.Error()
	}
	if errors.Is(cause, agent.ErrCompaction) && end.Status == event.Failed {
		end.Reason = event.ReasonCompaction
	}
	s.compaction = nil
	s.activity = ""
	s.deps.touch()
	return s.endLocked(event.Event{Type: event.TypeTurnEnd, TurnEnd: &end})
}

func (s *Session) savePartialLocked() error {
	if s.partial.Len() == 0 {
		return nil
	}
	if err := s.endLocked(event.Event{Type: event.TypeMessage, Message: &event.Message{
		Message:     llm.Message{Role: llm.Assistant, Text: tool.Cap(s.partial.String())},
		Interrupted: true,
	}}); err != nil {
		return err
	}
	s.resetTextLocked()
	return nil
}

func (s *Session) withdrawWaitersLocked() error {
	if approval := s.state.Approval; approval != nil && approval.Delegation == "" {
		if err := s.endLocked(event.Event{Type: event.TypeDecision, Decision: &event.Decision{
			Approval: approval.ID, Reason: undecidedText,
		}}); err != nil {
			return err
		}
	}
	if question := s.state.Question; question != nil {
		return s.endLocked(event.Event{Type: event.TypeAnswer, Answer: &event.Answer{
			Question: question.ID, Reason: unansweredText,
		}})
	}
	return nil
}

var _ agent.Host = (*turn)(nil)

// turn is the agent host of a running turn.
type turn struct {
	delegation string
	id         string
	s          *Session
	settings   *event.Settings // captured with the runtime; nil for direct test hosts
}

// textInterval is the most often a session sends streamed text, so
// that clients get a few frames a second rather than one per token.
var textInterval = 40 * time.Millisecond

// Text keeps streamed text, which an interrupted turn saves, sends it to
// clients at most every textInterval, and reports that the model
// responds.
func (t *turn) Text(delta string) {
	s := t.s
	s.mu.Lock()
	s.partial.WriteString(delta)
	if !s.flushing {
		s.flushing = true
		time.AfterFunc(textInterval, s.flushText)
	}
	responding := s.activity == "responding"
	s.mu.Unlock()
	if !responding {
		t.Activity("responding")
	}
}

func (s *Session) flushText() {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.flushing = false
	s.sendTextLocked()
}

// sendTextLocked sends the streamed text that clients lack.
func (s *Session) sendTextLocked() {
	if s.partial.Len() <= s.sent {
		return
	}
	text := s.partial.String()
	s.broadcastLocked(event.Event{Time: time.Now(), Type: event.TypeText, Text: &event.Text{
		Turn: s.state.Turn, Offset: s.sent, Delta: text[s.sent:],
	}})
	s.sent = len(text)
}

// resetTextLocked ends the streamed text of a model call; a send that
// still waits finds nothing to send.
func (s *Session) resetTextLocked() {
	s.partial.Reset()
	s.sent = 0
}

func (t *turn) Thinking() {
	t.Activity("thinking")
}

func (t *turn) Activity(text string) {
	t.s.mu.Lock()
	defer t.s.mu.Unlock()
	t.s.activity = text
	t.s.compaction = nil
	t.s.broadcastLocked(event.Event{
		Time: time.Now(), Type: event.TypeStatus, Status: &event.Status{Activity: text},
	})
}

func (t *turn) Conversation() []llm.Message {
	t.s.mu.Lock()
	defer t.s.mu.Unlock()
	if t.settings == nil {
		return t.s.state.Conversation()
	}
	return t.s.state.ConversationFor(t.settings.Provider, t.settings.Model)
}

func (t *turn) Record(message event.Message) error {
	t.s.mu.Lock()
	defer t.s.mu.Unlock()
	if message.Role == llm.Assistant {
		// clients get the streamed text before the message replaces it.
		t.s.sendTextLocked()
		if t.s.deps.Annotations && len(message.ToolCalls) == 0 && message.Text != "" {
			state := &t.s.state
			message.Marks = mark.Find(message.Text, state.Messages[state.Compact.Start:])
		}
	}
	// a file keeps its first version once, at its first change.
	if f := message.Facts; f != nil && f.Edit != nil && t.s.state.Touched(f.Edit.Path) {
		edit := *f.Edit
		edit.Before = ""
		facts := *f
		facts.Edit = &edit
		message.Facts = &facts
	}
	if err := t.s.appendLocked(
		event.Event{Type: event.TypeMessage, Message: &message},
	); err != nil {
		return err
	}
	if message.Role == llm.Assistant {
		// a rejected record leaves the stream for endTurnLocked to save.
		t.s.resetTextLocked()
	}
	return nil
}

func (t *turn) PendingSteer() bool {
	t.s.mu.Lock()
	defer t.s.mu.Unlock()
	return t.s.state.PendingSteer()
}

func (t *turn) Steer() (bool, error) {
	t.s.mu.Lock()
	defer t.s.mu.Unlock()
	// a voice discussion that ended is context, not input to answer.
	if err := t.s.voiceContextLocked(); err != nil {
		return false, err
	}
	delivered := false
	for _, input := range t.s.state.Queue() {
		if input.Mode != event.Steer {
			continue
		}
		if err := t.s.deliverLocked(input); err != nil {
			return delivered, err
		}
		delivered = true
	}
	children, err := t.s.deliverDelegationsLocked(false)
	if err != nil {
		return delivered || children, err
	}
	mail, err := t.s.deliverMailLocked()
	return delivered || children || mail, err
}

// Approve asks for a decision on call in ask mode. Concurrent calls wait
// one after the other, since only one approval waits at a time.
func (t *turn) Approve(ctx context.Context, call llm.ToolCall, effect string) (bool, error) {
	return t.approve(ctx, call, effect, false)
}

// Confirm keeps cross-session authority separate from ordinary tool permissions.
func (t *turn) Confirm(ctx context.Context, call llm.ToolCall, effect string) (bool, error) {
	return t.approve(ctx, call, effect, true)
}

func (t *turn) approve(
	ctx context.Context,
	call llm.ToolCall,
	effect string,
	required bool,
) (bool, error) {
	select {
	case t.s.approving <- struct{}{}:
		defer func() { <-t.s.approving }()
	case <-ctx.Done():
		return false, ctx.Err()
	}
	t.s.mu.Lock()
	if t.s.closing || ctx.Err() != nil {
		t.s.mu.Unlock()
		return false, context.Canceled
	}
	if !required && t.delegation == "" && t.s.state.Session.Settings.Permissions != event.Ask {
		t.s.mu.Unlock()
		return true, nil
	}
	id := event.NewID()
	decision := make(chan bool, 1)
	err := t.s.appendLocked(event.Event{Type: event.TypeApproval, Approval: &event.Approval{
		ID:         id,
		CallID:     call.ID,
		Tool:       call.Name,
		Effect:     effect,
		Delegation: t.delegation,
		Required:   required,
	}})
	if err == nil {
		t.s.decision = decision
	}
	t.s.mu.Unlock()
	if err != nil {
		return false, err
	}
	select {
	case approved := <-decision:
		return approved, nil
	case <-ctx.Done():
		return false, errors.Join(ctx.Err(), t.withdraw(id, decision))
	}
}

// withdraw records that approval id no longer waits. A decision, or the
// end of the turn, that came first already recorded it, and the fold
// accepts one decision per approval.
func (t *turn) withdraw(id string, decision chan bool) error {
	t.s.mu.Lock()
	defer t.s.mu.Unlock()
	if t.s.decision == decision {
		t.s.decision = nil
	}
	if t.s.state.Approval == nil || t.s.state.Approval.ID != id {
		return nil
	}
	return t.s.endLocked(event.Event{Type: event.TypeDecision, Decision: &event.Decision{
		Approval: id, Reason: "withdrawn",
	}})
}

// Ask shows the questions of call id to the reader and waits for the
// answer. Concurrent calls wait one after the other, since only one
// question waits at a time.
func (t *turn) Ask(ctx context.Context, id string, queries []event.Query) ([]event.Reply, error) {
	select {
	case t.s.asking <- struct{}{}:
		defer func() { <-t.s.asking }()
	case <-ctx.Done():
		return nil, ctx.Err()
	}
	t.s.mu.Lock()
	question := event.NewID()
	answer := make(chan []event.Reply, 1)
	err := t.s.appendLocked(event.Event{Type: event.TypeQuestion, Question: &event.Question{
		ID: question, CallID: id, Questions: queries,
	}})
	if err == nil {
		t.s.answer = answer
	}
	t.s.mu.Unlock()
	if err != nil {
		return nil, err
	}
	t.Activity("waiting for an answer")
	select {
	case replies := <-answer:
		return replies, nil
	case <-ctx.Done():
		return nil, errors.Join(ctx.Err(), t.withdrawQuestion(question, answer))
	}
}

// withdrawQuestion records that question id no longer waits, unless an
// answer or the end of the turn already did.
func (t *turn) withdrawQuestion(id string, answer chan []event.Reply) error {
	t.s.mu.Lock()
	defer t.s.mu.Unlock()
	if t.s.answer == answer {
		t.s.answer = nil
	}
	if t.s.state.Question == nil || t.s.state.Question.ID != id {
		return nil
	}
	return t.s.endLocked(event.Event{Type: event.TypeAnswer, Answer: &event.Answer{
		Question: id, Reason: "withdrawn",
	}})
}

func (t *turn) Compacted(compact event.Compact, keep int) error {
	t.s.mu.Lock()
	defer t.s.mu.Unlock()
	if t.id != t.s.state.Turn || t.id == "" {
		return errors.New("compaction belongs to a turn that is no longer running")
	}
	return t.compactedLocked(compact, keep)
}

// CompactionAttempt journals request diagnostics under the original turn's
// identity. A stale host cannot attach its results to a later turn.
func (t *turn) CompactionAttempt(attempt event.CompactAttempt) error {
	s := t.s
	s.mu.Lock()
	defer s.mu.Unlock()
	if t.id != s.state.Turn || t.id == "" {
		return errors.New("compaction attempt belongs to a turn that is no longer running")
	}
	attempt.Turn = t.id
	return s.appendLocked(event.Event{Type: event.TypeCompactAttempt, CompactAttempt: &attempt})
}

func (t *turn) compactedLocked(compact event.Compact, keep int) error {
	compact.Start = len(t.s.state.Messages) - keep
	if err := t.s.appendLocked(
		event.Event{Type: event.TypeCompact, Compact: &compact},
	); err != nil {
		return err
	}
	// compaction leaves memory out, so the model sees it again now.
	_ = t.s.recallLocked(t.s.lastInputLocked(), true)
	return nil
}

// childReporter cannot leak late callbacks into the next turn.
func (s *Session) childReporter(ctx context.Context, id string) func(event.Event) {
	return func(e event.Event) {
		s.mu.Lock()
		defer s.mu.Unlock()
		if ctx.Err() != nil || s.state.Turn != id || s.closing {
			return
		}
		s.broadcastLocked(e)
	}
}

func (t *turn) Compaction(progress event.CompactionProgress) {
	s := t.s
	s.mu.Lock()
	defer s.mu.Unlock()
	if t.id == "" || t.id != s.state.Turn {
		return
	}
	progress.Turn = t.id
	s.activity, s.compaction = "compacting", &progress
	s.broadcastLocked(event.Event{
		Time: time.Now(), Type: event.TypeStatus,
		Status: &event.Status{Activity: "compacting", Compaction: &progress},
	})
}

func (s *Session) deliverTurnLocked(queue []event.Input) error {
	if s.state.Session.Aside != nil {
		if len(queue) == 0 {
			return nil
		}
		return s.deliverLocked(queue[0])
	}
	_ = s.voiceContextLocked()
	if len(queue) == 0 {
		_, err := s.deliverDelegationsLocked(false)
		return err
	}
	_ = s.recallLocked(queue[0].Text, false)
	if err := s.deliverLocked(queue[0]); err != nil {
		return err
	}
	_, err := s.deliverDelegationsLocked(true)
	return err
}

// capturePrompt records every native boundary while sharing unchanged definitions.
func (s *Session) capturePrompt(
	id string,
	settings event.Settings,
) func(agent.PromptCapture) error {
	return func(capture agent.PromptCapture) error {
		s.mu.Lock()
		defer s.mu.Unlock()
		if s.state.Turn != id {
			return errors.New("prompt requires its active turn")
		}
		p := capture.Prompt
		p.Turn = id
		if request := capture.Request; request != nil {
			p.Instructions, p.Tools, p.Scope = request.Instructions, request.Tools, "system"
			p.Native = s.nativeContext(*request, settings)
			s.sharePromptBody(&p)
		} else if reflect.DeepEqual(s.state.Prompt, &p) {
			return nil
		}
		return s.appendLocked(event.Event{Type: event.TypePrompt, Prompt: &p})
	}
}

func (s *Session) sharePromptBody(p *event.Prompt) {
	previous := s.state.Prompt
	if previous == nil || previous.Turn != p.Turn || previous.Scope != p.Scope ||
		previous.Instructions != p.Instructions || !reflect.DeepEqual(previous.Tools, p.Tools) {
		return
	}
	p.BodyRef = previous.BodyRef
	if p.BodyRef == 0 {
		p.BodyRef = s.state.PromptSeq
	}
	p.Instructions, p.Tools = "", nil
}
