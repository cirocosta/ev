package routine

import (
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

var (
	auditedID = strings.Repeat("a", 32)
	childLog  = strings.Repeat("c", 32)
)

// writeLog writes a session log of events, numbering them.
func writeLog(t *testing.T, dir, id string, events ...event.Event) {
	t.Helper()
	var b strings.Builder
	start := time.Date(2026, 10, 19, 9, 0, 0, 0, time.UTC)
	for i, e := range events {
		e.Seq, e.Time = uint64(i+1), start.Add(time.Duration(i)*time.Second)
		data, err := json.Marshal(e)
		if err != nil {
			t.Fatal(err)
		}
		b.Write(data)
		b.WriteByte('\n')
	}
	if err := os.WriteFile(filepath.Join(dir, id+".jsonl"), []byte(b.String()), 0o600); err != nil {
		t.Fatal(err)
	}
}

func message(role, text string) event.Event {
	return event.Event{Type: event.TypeMessage, Message: &event.Message{
		Message: llm.Message{Role: role, Text: text},
	}}
}

func turn(id string, status string, body ...event.Event) []event.Event {
	out := []event.Event{{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: id}}}
	out = append(out, body...)
	return append(out, event.Event{
		Type: event.TypeTurnEnd, TurnEnd: &event.TurnEnd{ID: id, Status: status},
	})
}

func sessionEvent(id string, parent *event.Parent) event.Event {
	return event.Event{Type: event.TypeSession, Session: &event.Session{
		ID: id, Cwd: "/w", Parent: parent,
	}}
}

// work is a turn that ran tests and claimed the work done.
func work(id string) []event.Event {
	call := event.Event{Type: event.TypeMessage, Message: &event.Message{Message: llm.Message{
		Role: llm.Assistant,
		ToolCalls: []llm.ToolCall{{
			ID: "c1", Name: "shell", Arguments: json.RawMessage(`{"command":"secret-args"}`),
		}},
	}}}
	result := event.Event{Type: event.TypeMessage, Message: &event.Message{
		Message: llm.Message{Role: llm.Tool, ToolCallID: "c1", Text: "ok  ./..."},
	}}
	return turn(id, event.Done,
		message(llm.User, "Add add(a, b) to math.go and run the tests"),
		call, result,
		message(llm.User, "also document it"),
		message(llm.Assistant, "Done: add is implemented, documented, and tests pass."),
	)
}

// jevServer answers audits with a verdict and records each request.
type jevServer struct {
	mu       sync.Mutex
	requests []map[string]any
	auth     []string
	body     string
}

func (s *jevServer) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	data, _ := io.ReadAll(r.Body)
	var request map[string]any
	_ = json.Unmarshal(data, &request)
	s.mu.Lock()
	s.requests = append(s.requests, request)
	s.auth = append(s.auth, r.Header.Get("Authorization"))
	body := s.body
	s.mu.Unlock()
	_, _ = io.WriteString(w, body)
}

const notDone = `{"answers":{
 "continuation":{"type":"choice","choice":"continue","confidence":0.97,
  "probabilities":{"finish":0.02,"continue":0.97,"awaiting-user":0.01,"blocked":0}},
 "gap":{"type":"choice","choice":"unverified","confidence":0.9,
  "probabilities":{"none":0.02,"unverified":0.9,"incomplete":0.05,"failing":0.01,"needs-user":0.01,"unclear":0.01}}},
 "usage":{"input_tokens":600,"output_tokens":110}}`

func newJev(t *testing.T, server *jevServer) (*Jev, string) {
	t.Helper()
	dir := t.TempDir()
	web := httptest.NewServer(server)
	t.Cleanup(web.Close)
	return &Jev{
		Dir:      dir,
		Key:      func() (string, error) { return "test-key", nil },
		Since:    time.Hour,
		Endpoint: web.URL,
	}, dir
}

// TestJevAuditsEachFinishedTurnOnce lists a session whose last turn
// ended done, once per turn, and leaves out a running session and a
// subagent's.
func TestJevAuditsEachFinishedTurnOnce(t *testing.T) {
	jev, dir := newJev(t, &jevServer{body: notDone})
	writeLog(
		t,
		dir,
		auditedID,
		append([]event.Event{sessionEvent(auditedID, nil)}, work("t1")...)...)
	running := strings.Repeat("b", 32)
	writeLog(t, dir, running, sessionEvent(running, nil),
		event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "t1"}})
	writeLog(t, dir, childLog, append([]event.Event{
		sessionEvent(childLog, &event.Parent{Session: auditedID, Call: "c"}),
	}, work("t1")...)...)
	targets, err := jev.Targets(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	if len(targets) != 1 || targets[0] != (Target{ID: auditedID, Marker: "t1"}) {
		t.Fatalf("targets: %+v", targets)
	}
	failed := append([]event.Event{sessionEvent(auditedID, nil)}, work("t1")...)
	failed = append(failed, turn("t2", event.Failed, message(llm.User, "more"))...)
	writeLog(t, dir, auditedID, failed...)
	if targets, _ := jev.Targets(context.Background()); len(targets) != 0 {
		t.Errorf("a failed turn is audited: %+v", targets)
	}
}

// TestJevSendsTheTurnAsEvidence sends what gx sends: the request, the
// later words of the user, and the transcript with tool output labeled
// by its tool and never its arguments; and keeps the verdict with a
// reason from the gap Jev names.
func TestJevSendsTheTurnAsEvidence(t *testing.T) {
	server := &jevServer{body: notDone}
	jev, dir := newJev(t, server)
	writeLog(
		t,
		dir,
		auditedID,
		append([]event.Event{sessionEvent(auditedID, nil)}, work("t1")...)...)
	data, err := jev.Run(context.Background(), Target{ID: auditedID, Marker: "t1"}, nil)
	if err != nil {
		t.Fatal(err)
	}
	if server.auth[0] != "Bearer test-key" {
		t.Errorf("auth: %q", server.auth[0])
	}
	sent, _ := json.Marshal(server.requests[0]["state"])
	var evidence Evidence
	if err := json.Unmarshal(sent, &evidence); err != nil {
		t.Fatal(err)
	}
	if evidence.Objective != "Add add(a, b) to math.go and run the tests" ||
		len(evidence.UserUpdates) != 1 || evidence.UserUpdates[0] != "also document it" {
		t.Errorf("intent: %+v", evidence)
	}
	text := string(sent)
	if strings.Contains(text, "secret-args") ||
		!strings.Contains(text, "[transcript tool: shell; arguments omitted]") {
		t.Errorf("tool evidence: %s", text)
	}
	verdicts := Verdicts(&Result{Data: data})
	if len(verdicts) != 1 {
		t.Fatalf("verdicts: %s", data)
	}
	v := verdicts[0]
	if v.Turn != "t1" || v.Verdict != event.VerdictNotDone || v.Gap != "unverified" ||
		v.Reason != "The checks the request calls for were not shown to pass" ||
		v.Evidence.ToolResults != 1 || v.Usage.InputTokens != 600 {
		t.Errorf("verdict: %+v", v)
	}
	again, err := jev.Run(context.Background(), Target{ID: auditedID, Marker: "t1"},
		&Result{Data: data})
	if err != nil {
		t.Fatal(err)
	}
	if n := len(Verdicts(&Result{Data: again})); n != 2 {
		t.Errorf("history keeps %d verdicts", n)
	}
	if _, err := jev.Run(
		context.Background(),
		Target{ID: auditedID, Marker: "t0"},
		nil,
	); err == nil {
		t.Error("audited a turn that is no longer the last")
	}
}

// TestJevVerdicts maps Jev's choice and confidence to a verdict as gx
// reads them: only a confident finish verifies.
func TestJevVerdicts(t *testing.T) {
	answer := func(c string, confidence float64) jevAnswer {
		return jevAnswer{choice: choice{c, confidence, map[string]float64{
			"finish": 0.55, "continue": 0.4,
		}}, gap: choice{Choice: "incomplete"}}
	}
	for _, tc := range []struct {
		choice     string
		confidence float64
		verdict    string
		reason     string
	}{
		{"finish", 0.95, event.VerdictVerified, "The transcript shows the asked work done"},
		{"continue", 0.9, event.VerdictNotDone, "Part of the requested work is not done"},
		{"awaiting-user", 0.9, event.VerdictUncertain, "The next step needs your decision or approval"},
		{"blocked", 0.9, event.VerdictUncertain, "Completion cannot be judged safely from the transcript"},
		{"finish", 0.55, event.VerdictUncertain, "Probably done, but only 55% sure"},
	} {
		v := answer(tc.choice, tc.confidence).verdict()
		if v.Verdict != tc.verdict || v.Reason != tc.reason {
			t.Errorf("%s at %.2f: %s, %q", tc.choice, tc.confidence, v.Verdict, v.Reason)
		}
	}
}

// TestJevRejectsInvalidAnswers refuses an answer whose distribution
// does not hold, as gx does.
func TestJevRejectsInvalidAnswers(t *testing.T) {
	if _, err := parseJev([]byte(notDone)); err != nil {
		t.Fatalf("valid: %v", err)
	}
	for name, body := range map[string]string{
		"malformed":  `{`,
		"no gap":     strings.Replace(notDone, `"gap"`, `"other"`, 1),
		"bad sum":    strings.Replace(notDone, `"finish":0.02`, `"finish":0.5`, 1),
		"not chosen": strings.Replace(notDone, `"choice":"continue"`, `"choice":"finish"`, 1),
	} {
		if _, err := parseJev([]byte(body)); err == nil {
			t.Errorf("%s: accepted", name)
		}
	}
}

// TestShortRequestsCarryTheirContext gives a short request, such as a
// yes, the request and answer before it.
func TestShortRequestsCarryTheirContext(t *testing.T) {
	events := []event.Event{sessionEvent(auditedID, nil)}
	events = append(events, turn("t1", event.Done,
		message(llm.User, "Should I also add sub(a, b)?"),
		message(llm.Assistant, "I can add sub; shall I?"))...)
	events = append(events, turn("t2", event.Done,
		message(llm.User, "yes"),
		message(llm.Assistant, "Added sub."))...)
	last, ok := lastTurn(events)
	if !ok {
		t.Fatal("no turn")
	}
	evidence := JevEvidence(events, last)
	if evidence.Objective != "yes" || len(evidence.Clarification) != 2 ||
		evidence.Clarification[1].Content != "I can add sub; shall I?" {
		t.Errorf("clarification: %+v", evidence)
	}
}

func TestReadKey(t *testing.T) {
	dir := t.TempDir()
	path := filepath.Join(dir, "typesafe-auth.json")
	if _, err := ReadKey(path); err == nil {
		t.Error("read a missing key")
	}
	if err := os.WriteFile(path, []byte(`{"key":" k "}`), 0o600); err != nil {
		t.Fatal(err)
	}
	if key, err := ReadKey(path); err != nil || key != "k" {
		t.Errorf("key %q, %v", key, err)
	}
}

// TestAContinuationIsJudgedByItsRequest audits a turn that Jev's own
// Continue started against the request it continues, never the steer.
func TestAContinuationIsJudgedByItsRequest(t *testing.T) {
	events := []event.Event{sessionEvent(auditedID, nil)}
	events = append(events, turn("t1", event.Done,
		message(llm.User, "Add sub(a, b) and run the tests"),
		message(llm.Assistant, "Added sub."))...)
	events = append(events, turn("t2", event.Done,
		message(llm.User, ContinuePrompt(&event.Verdict{Reason: "Checks did not run"})),
		message(llm.Assistant, "Ran the tests; they pass."))...)
	last, _ := lastTurn(events)
	evidence := JevEvidence(events, last)
	if evidence.Objective != "Add sub(a, b) and run the tests" || len(evidence.UserUpdates) != 0 {
		t.Errorf("objective %q, updates %q", evidence.Objective, evidence.UserUpdates)
	}
	// a continuation of a continuation still finds the request.
	events = append(events, turn("t3", event.Done,
		message(llm.User, ContinuePrompt(&event.Verdict{Reason: "Still unsure"})),
		message(llm.Assistant, "Checked again."))...)
	last, _ = lastTurn(events)
	if got := JevEvidence(events, last).Objective; got != "Add sub(a, b) and run the tests" {
		t.Errorf("after two continuations: %q", got)
	}
}
