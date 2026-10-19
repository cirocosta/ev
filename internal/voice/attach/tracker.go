package attach

import (
	"fmt"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/voice"
)

// Update is what a target reports of a request, or of the session's work
// when ID is empty: progress for the voice model, or a final result, and
// the request's new status, empty when it did not change.
type Update struct {
	voice.Update
	Input  string
	Status string
}

// request is a delegation the target submitted as one input.
type request struct {
	id       string
	revision uint64
	input    string
	text     string
}

// tracker folds a session's events and turns those about submitted
// requests into updates: accepted when the input is in the log, running
// when a turn delivers it, progress while that turn runs, and the turn's
// final text or failure when it ends. A turn that leaves subagent work
// out hands its requests to a later turn, which gets the results. Work
// of typed input reaches the voice model as unaddressed updates, as in
// gx.
type tracker struct {
	state   event.State
	live    bool
	closed  bool
	pending map[string]request
	turn    []request
	// waiting are requests whose turn ended with subagent work out.
	waiting []request
	calls   map[string]string
	answer  string
	out     []Update
}

func newTracker() *tracker {
	return &tracker{pending: make(map[string]request), calls: make(map[string]string)}
}

// track remembers a submitted request, before its input can arrive.
func (t *tracker) track(r request) { t.pending[r.input] = r }

// apply folds e and returns the updates it caused. Replayed events only
// fold: they are older than any request.
func (t *tracker) apply(e event.Event) ([]Update, error) {
	if e.Type == event.TypeLive {
		t.live = true
		return nil, nil
	}
	if e.Seq == 0 {
		return nil, nil
	}
	if err := t.state.Apply(e); err != nil {
		return nil, err
	}
	if !t.live {
		return nil, nil
	}
	t.out = nil
	t.observe(e)
	return t.out, nil
}

func (t *tracker) observe(e event.Event) {
	switch e.Type {
	case event.TypeInput:
		if r, ok := t.pending[e.Input.ID]; ok {
			t.emit(
				r,
				voice.RequestAccepted,
				false,
				"The session accepted the request into its queue. Work and a final result are still pending.",
			)
		}
	case event.TypeTurnStart:
		t.turn, t.waiting, t.answer = t.waiting, nil, ""
	case event.TypeMessage:
		t.message(e.Message)
	case event.TypeCompact:
		t.progress("The session is compacting its context before it continues. " +
			"This is progress, not a final result; do not repeat the pending request.")
	case event.TypeDiscard:
		if r, ok := t.pending[e.Discard.Input]; ok {
			delete(t.pending, r.input)
			t.emit(r, voice.RequestFailed, true, "The session dropped the request: "+
				e.Discard.Reason+". Do not claim it was done.")
		}
	case event.TypeTurnEnd:
		t.end(e.TurnEnd)
	case event.TypeClose:
		t.closed = true
	}
}

func (t *tracker) message(m *event.Message) {
	switch m.Role {
	case llm.User:
		t.delivered(m.Input)
	case llm.Assistant:
		t.assistant(m)
	case llm.Tool:
		outcome := "finished"
		if m.Failed {
			outcome = "failed"
		}
		t.progress(fmt.Sprintf("Session tool %s %s. This is progress, not a final result.",
			t.calls[m.ToolCallID], outcome))
		delete(t.calls, m.ToolCallID)
	}
}

// delivered marks the request of input as running in the open turn.
func (t *tracker) delivered(input string) {
	r, ok := t.pending[input]
	if !ok || input == "" {
		return
	}
	delete(t.pending, input)
	t.turn = append(t.turn, r)
	// an answer the turn gave before the request arrived is not its result.
	t.answer = ""
	t.emit(r, voice.RequestRunning, false,
		"The session started working on the request. A final result is still pending.")
}

// assistant keeps the turn's latest answer and reports its tool calls.
func (t *tracker) assistant(m *event.Message) {
	if m.Text != "" && len(m.ToolCalls) == 0 && !m.Interrupted {
		t.answer = m.Text
	}
	for _, call := range m.ToolCalls {
		t.calls[call.ID] = call.Name
		t.progress(fmt.Sprintf("Session tool %s started. This is progress, not a final result.",
			call.Name))
	}
}

// end reports the result of the turn to each request it delivered, or
// to the voice model at large when typed input started it.
func (t *tracker) end(end *event.TurnEnd) {
	if end.Status == event.Done && len(t.turn) > 0 && t.state.DelegationWorking() {
		for _, r := range t.turn {
			t.emit(r, "", false, "The session handed work to subagents and waits for "+
				"their results. A final result is still pending.")
		}
		t.waiting, t.turn, t.answer = t.turn, nil, ""
		return
	}
	status, text := voice.RequestDone, t.answer
	switch {
	case end.Status == event.Interrupted:
		status = voice.RequestFailed
		text = "The session's work was interrupted before it finished. Do not claim success."
	case end.Status == event.Failed:
		status = voice.RequestFailed
		text = "The session's work did not complete successfully: " + end.Error +
			". Do not claim success or retry automatically."
	case text == "":
		text = "The session returned no final result. Do not claim the task succeeded."
	}
	if len(t.turn) == 0 {
		t.out = append(t.out, Update{Update: voice.Update{Text: text, Final: true}})
	}
	for _, r := range t.turn {
		t.emit(r, status, true, text)
	}
	t.turn, t.answer = nil, ""
}

func (t *tracker) progress(text string) {
	if len(t.turn) == 0 {
		if t.state.Turn != "" {
			t.out = append(t.out, Update{Update: voice.Update{Text: text}})
		}
		return
	}
	for _, r := range t.turn {
		t.emit(r, "", false, text)
	}
}

func (t *tracker) emit(r request, status string, final bool, text string) {
	t.out = append(t.out, Update{
		Update: voice.Update{ID: r.id, Revision: r.revision, Text: text, Final: final},
		Input:  r.input,
		Status: status,
	})
}
