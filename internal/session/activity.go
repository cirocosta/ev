package session

import (
	"bufio"
	"encoding/json"
	"errors"
	"io"
	"os"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// Span kinds.
const (
	SpanTurn     = "turn"
	SpanTool     = "tool"
	SpanApproval = "approval"
)

// Span is a stretch of time a session spent in a turn, a tool call, or an
// approval. End is zero while the span is open.
type Span struct {
	Kind  string    `json:"kind"`
	Start time.Time `json:"start"`
	End   time.Time `json:"end,omitzero"`
	// Name is the tool of a tool span.
	Name string `json:"name,omitzero"`
}

// Activity is what one session did in a window of time.
type Activity struct {
	Info
	Spans []Span `json:"spans"`
}

// The texts that recovery writes when it ends a turn the server stopped
// in; the activity view recognizes them.
const (
	restartedText  = "the server restarted"
	undecidedText  = "the turn ended before a decision"
	unansweredText = "the turn ended before an answer"
)

// tracker turns events into spans, one event at a time.
type tracker struct {
	spans    []Span
	turn     int
	approval int
	calls    map[string]int
	// started is when this server started, zero for none: a turn that
	// ends interrupted right after it, with nothing since before it, was
	// ended by recovery.
	started time.Time
	// restarted marks a turn whose open calls recovery answered.
	restarted bool
	// last is the time of the last event that recovery did not write, so
	// that a turn the server stopped in ends when it went quiet.
	last time.Time
}

func newTracker(started time.Time) *tracker {
	return &tracker{turn: -1, approval: -1, calls: make(map[string]int), started: started}
}

func (t *tracker) open(span Span) int {
	t.spans = append(t.spans, span)
	return len(t.spans) - 1
}

func (t *tracker) end(index int, at time.Time) {
	if index >= 0 && t.spans[index].End.IsZero() {
		t.spans[index].End = at
	}
}

func (t *tracker) add(e event.Event) {
	if e.Type == event.TypeObservation {
		return
	}
	switch {
	case e.TurnStart != nil:
		t.turn = t.open(Span{Kind: SpanTurn, Start: e.Time})
	case e.Message != nil:
		t.message(e.Time, e.Message)
	case e.Approval != nil:
		t.approval = t.open(Span{Kind: SpanApproval, Start: e.Time, Name: e.Approval.Tool})
	case e.Decision != nil:
		t.end(t.approval, e.Time)
	case e.TurnEnd != nil:
		t.endTurn(e.Time, t.recovering(e))
	}
	if !recovery(e) {
		t.last = e.Time
	}
}

func (t *tracker) message(at time.Time, m *event.Message) {
	if m.Role == llm.Tool {
		t.restarted = t.restarted || isRestart(m)
		if index, ok := t.calls[m.ToolCallID]; ok {
			t.end(index, at)
			delete(t.calls, m.ToolCallID)
		}
		return
	}
	for _, call := range m.ToolCalls {
		t.calls[call.ID] = t.open(Span{Kind: SpanTool, Start: at, Name: call.Name})
	}
}

// recovering reports whether recovery wrote the turn end e.
func (t *tracker) recovering(e event.Event) bool {
	if t.restarted {
		return true
	}
	return e.TurnEnd.Status == event.Interrupted && !t.started.IsZero() &&
		t.last.Before(t.started) && !e.Time.Before(t.started)
}

// endTurn closes the turn and what is open in it. A turn that recovery
// ended closes at its last event before the stop, not at the restart.
func (t *tracker) endTurn(at time.Time, recovered bool) {
	if recovered && t.turn >= 0 {
		at = t.last
		for i := t.turn; i < len(t.spans); i++ {
			if t.spans[i].End.After(at) {
				t.spans[i].End = at
			}
		}
	}
	t.closeAll(at)
}

// closeAll ends every open span at at.
func (t *tracker) closeAll(at time.Time) {
	t.end(t.turn, at)
	t.end(t.approval, at)
	for _, index := range t.calls {
		t.end(index, at)
	}
	t.turn, t.approval, t.restarted = -1, -1, false
	clear(t.calls)
}

func isRestart(m *event.Message) bool {
	return m.Failed && strings.HasPrefix(m.Text, restartedText)
}

// recovery reports whether recovery may have written e.
func recovery(e event.Event) bool {
	switch {
	case e.Message != nil:
		return e.Message.Role == llm.Tool && isRestart(e.Message)
	case e.Decision != nil:
		return e.Decision.Reason == undecidedText
	case e.Answer != nil:
		return e.Answer.Reason == unansweredText
	}
	return false
}

// within returns the spans that are open or end after since.
func within(spans []Span, since time.Time) []Span {
	expired := func(s Span) bool {
		return !s.End.IsZero() && !s.End.After(since)
	}
	first := 0
	for first < len(spans) && expired(spans[first]) {
		first++
	}
	return slices.DeleteFunc(slices.Clone(spans[first:]), expired)
}

// activityCache remembers the spans of logs that are not loaded. Such a
// log does not change until it loads, so its size and time identify it.
type activityCache struct {
	mu   sync.Mutex
	logs map[string]cachedLog
}

type cachedLog struct {
	size  int64
	mod   time.Time
	spans []Span
}

// Activity describes what each session did after since: loaded sessions
// from memory, the others from their logs, which are only read.
// Sessions without spans in that time are left out.
func (m *Manager) Activity(since time.Time) ([]Activity, error) {
	ids, loaded, err := m.scan()
	if err != nil {
		return nil, err
	}
	var all []Activity
	for _, id := range ids {
		var a Activity
		if s, ok := loaded[id]; ok {
			a = s.spans(since, m.started)
		} else {
			a = m.logActivity(id, since)
		}
		if len(a.Spans) > 0 {
			all = append(all, a)
		}
	}
	slices.SortFunc(all, func(a, b Activity) int { return b.Updated.Compare(a.Updated) })
	return all, nil
}

// spans folds the events the session's tracker has not seen yet, so that
// each event is tracked once however often activity is asked for.
func (s *Session) spans(since, started time.Time) Activity {
	info := s.Info()
	if info.Updated.Before(since) && info.Status != StatusRunning && !Waiting(info.Status) {
		return Activity{Info: info}
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.tracker == nil {
		s.tracker = newTracker(started)
	}
	for _, e := range s.events[s.tracked:] {
		s.tracker.add(e)
	}
	s.tracked = len(s.events)
	return Activity{Info: info, Spans: within(s.tracker.spans, since)}
}

// logActivity describes a log that is not loaded. Its open spans end at
// its last event, since nothing runs them.
func (m *Manager) logActivity(id string, since time.Time) Activity {
	path := m.path(id)
	stat, err := os.Stat(path)
	if err != nil || stat.ModTime().Before(since) {
		return Activity{}
	}
	info, err := m.peek(id)
	if err != nil {
		return Activity{}
	}
	m.cache.mu.Lock()
	cached, ok := m.cache.logs[id]
	m.cache.mu.Unlock()
	if !ok || cached.size != stat.Size() || !cached.mod.Equal(stat.ModTime()) {
		spans, err := readSpans(path, m.started)
		if err != nil {
			return Activity{}
		}
		cached = cachedLog{size: stat.Size(), mod: stat.ModTime(), spans: spans}
		m.cache.mu.Lock()
		if m.cache.logs == nil {
			m.cache.logs = make(map[string]cachedLog)
		}
		m.cache.logs[id] = cached
		m.cache.mu.Unlock()
	}
	return Activity{Info: info, Spans: within(cached.spans, since)}
}

// readSpans reads the spans of a log without opening it for writing.
func readSpans(path string, started time.Time) ([]Span, error) {
	file, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer func() { _ = file.Close() }()
	reader := bufio.NewReader(file)
	t := newTracker(started)
	var scratch []byte
	for {
		line, err := readEventLine(reader, &scratch)
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			return nil, err
		}
		var e event.Event
		if json.Unmarshal(line, &e) != nil {
			break
		}
		t.add(e)
	}
	t.closeAll(t.last)
	return t.spans, nil
}
