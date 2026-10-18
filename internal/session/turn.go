package session

import (
	"context"
	"errors"
	"fmt"
	"time"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

// errRestarted ends the turns that a server stop or crash left open.
var errRestarted = errors.New("the server restarted during this turn")

// startTurnLocked opens a turn that delivers the first queued input. The
// turn runs on its own goroutine.
func (s *Session) startTurnLocked() {
	queue := s.state.Queue()
	if s.closing || s.broken != nil || len(queue) == 0 {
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
	err = s.deliverLocked(queue[0])
	ctx, cancel := context.WithCancel(context.Background())
	s.cancel = cancel
	s.turns.Add(1)
	go s.runTurn(ctx, id, err)
}

func (s *Session) deliverLocked(input event.Input) error {
	return s.appendLocked(event.Event{Type: event.TypeMessage, Message: &event.Message{
		Message: llm.Message{Role: llm.User, Text: input.Text},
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
	// a failed append marks the session broken; nothing more can be recorded.
	_ = s.endTurnLocked(id, usage, err)
	s.startTurnLocked()
}

// loop runs the agent loop and turns a panic into an error, so that one
// session cannot take the server down.
func (s *Session) loop(ctx context.Context) (usage llm.Usage, err error) {
	defer func() {
		if r := recover(); r != nil {
			err = fmt.Errorf("internal error: %v", r)
		}
	}()
	s.mu.Lock()
	info := s.state.Session
	settings := info.Settings
	s.mu.Unlock()
	provider, err := s.deps.Provider(settings)
	if err != nil {
		return usage, err
	}
	loop := agent.Loop{
		Provider:     provider,
		Tools:        s.tools,
		Instructions: s.deps.instructions(info),
		Session:      info.ID,
		Compactor:    &agent.Compactor{Provider: provider, Window: s.deps.Window(settings.Model)},
	}
	return loop.Run(ctx, &turn{s: s})
}

// endTurnLocked closes turn id: it saves interrupted text, answers tool
// calls that have no result, withdraws a waiting approval, and records how
// the turn ended. Recovery after a restart uses the same steps. These
// events may use the log's headroom, so that a full log still ends.
func (s *Session) endTurnLocked(id string, usage llm.Usage, cause error) error {
	err := s.closeCallsLocked(cause)
	if s.partial.Len() > 0 {
		text := s.partial.String()
		s.partial.Reset()
		err = errors.Join(
			err,
			s.endLocked(event.Event{Type: event.TypeMessage, Message: &event.Message{
				Message:     llm.Message{Role: llm.Assistant, Text: tool.Cap(text)},
				Interrupted: true,
			}}),
		)
	}
	if approval := s.state.Approval; approval != nil {
		err = errors.Join(
			err,
			s.endLocked(event.Event{Type: event.TypeDecision, Decision: &event.Decision{
				Approval: approval.ID, Reason: "the turn ended before a decision",
			}}),
		)
	}
	end := event.TurnEnd{ID: id, Status: event.Done, Usage: usage}
	switch {
	case errors.Is(cause, errRestarted), errors.Is(cause, context.Canceled):
		end.Status = event.Interrupted
	case cause != nil:
		end.Status, end.Error = event.Failed, cause.Error()
	}
	s.activity = ""
	return errors.Join(err, s.endLocked(event.Event{Type: event.TypeTurnEnd, TurnEnd: &end}))
}

func (s *Session) closeCallsLocked(cause error) error {
	when := "the turn was interrupted"
	if errors.Is(cause, errRestarted) {
		when = "the server restarted"
	}
	text := when + " before a result was recorded; the outcome is unknown, check the state"
	var err error
	for _, call := range s.state.OpenCalls() {
		err = errors.Join(
			err,
			s.endLocked(event.Event{Type: event.TypeMessage, Message: &event.Message{
				Message: llm.Message{Role: llm.Tool, ToolCallID: call.ID, Text: text},
				Failed:  true,
			}}),
		)
	}
	return err
}

var _ agent.Host = (*turn)(nil)

// turn is the agent host of a running turn.
type turn struct {
	s *Session
}

// Text keeps streamed text, which an interrupted turn saves, and reports
// that the model responds. Clients see the text when its message is
// recorded.
func (t *turn) Text(delta string) {
	t.s.mu.Lock()
	t.s.partial.WriteString(delta)
	responding := t.s.activity == "responding"
	t.s.mu.Unlock()
	if !responding {
		t.Activity("responding")
	}
}

func (t *turn) Thinking() {
	t.Activity("thinking")
}

func (t *turn) Activity(text string) {
	t.s.mu.Lock()
	defer t.s.mu.Unlock()
	t.s.activity = text
	t.s.broadcastLocked(event.Event{
		Time: time.Now(), Type: event.TypeStatus, Status: &event.Status{Activity: text},
	})
}

func (t *turn) Conversation() []llm.Message {
	t.s.mu.Lock()
	defer t.s.mu.Unlock()
	return t.s.state.Conversation()
}

func (t *turn) Record(message event.Message) error {
	t.s.mu.Lock()
	defer t.s.mu.Unlock()
	if message.Role == llm.Assistant {
		t.s.partial.Reset()
	}
	return t.s.appendLocked(event.Event{Type: event.TypeMessage, Message: &message})
}

func (t *turn) Steer() (bool, error) {
	t.s.mu.Lock()
	defer t.s.mu.Unlock()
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
	return delivered, nil
}

// Approve asks for a decision on call in ask mode. Concurrent calls wait
// one after the other, since only one approval waits at a time.
func (t *turn) Approve(ctx context.Context, call llm.ToolCall, effect string) (bool, error) {
	t.s.approving.Lock()
	defer t.s.approving.Unlock()
	t.s.mu.Lock()
	if t.s.state.Session.Settings.Permissions != event.Ask {
		t.s.mu.Unlock()
		return true, nil
	}
	id := event.NewID()
	decision := make(chan bool, 1)
	t.s.decision = decision
	err := t.s.appendLocked(event.Event{Type: event.TypeApproval, Approval: &event.Approval{
		ID: id, CallID: call.ID, Tool: call.Name, Effect: effect,
	}})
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

func (t *turn) Compacted(summary string, keep int) error {
	t.s.mu.Lock()
	defer t.s.mu.Unlock()
	start := len(t.s.state.Messages) - keep
	return t.s.appendLocked(event.Event{
		Type: event.TypeCompact, Compact: &event.Compact{Summary: summary, Start: start},
	})
}
