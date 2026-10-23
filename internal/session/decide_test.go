package session

import (
	"context"
	"encoding/json"
	"slices"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/typesafe"
)

func TestDecideRecordsAnswerAndDoesNotHoldSessionLock(t *testing.T) {
	const args = `{"state":"unit tests pass; integration not run","questions":[{"id":"ready","type":"noul","instructions":"Integration is verified."}]}`
	for _, child := range []bool{false, true} {
		t.Run(map[bool]string{false: "parent", true: "child"}[child], func(t *testing.T) {
			h := newHarness(t, call("decide", args), say("Run integration tests next."))
			var s *Session
			h.manager.deps.Decide = func(_ context.Context, r typesafe.Request) (typesafe.Response, error) {
				// Info takes the session lock; a tool callback must not own it.
				if s.Info().Status != StatusRunning {
					t.Error("session not running")
				}
				if r.State != "unit tests pass; integration not run" {
					t.Errorf("unexpected state: %q", r.State)
				}
				p := 0.1
				tokens := int64(1)
				return typesafe.Response{
					Model:   typesafe.Model,
					Answers: map[string]typesafe.Answer{"ready": {Type: "noul", Noul: &p}},
					Usage:   &typesafe.Usage{Input: &tokens, Output: &tokens},
				}, nil
			}
			var parent *event.Parent
			if child {
				parent = &event.Parent{Session: event.NewID(), Call: "parent-call"}
			}
			s = h.createChild(event.Ask, parent)
			sub := subscribe(t, s)
			submit(t, s, "a", event.Queue, "Check readiness")
			if end := await(t, sub, event.TypeTurnEnd); end.TurnEnd.Status != event.Done {
				t.Fatalf("end=%+v", end.TurnEnd)
			}
			if !slices.ContainsFunc(
				h.model.request(0).Tools,
				func(s llm.ToolSpec) bool { return s.Name == "decide" },
			) {
				t.Fatal("tool not advertised")
			}
			messages := h.model.request(1).Messages
			result := messages[len(messages)-1]
			if result.Role != llm.Tool || !json.Valid([]byte(result.Text)) ||
				!strings.Contains(result.Text, `"noul":0.1`) {
				t.Fatalf("result=%+v", result)
			}
			// recovery reads the same tool observation without asking Jev again.
			if err := h.manager.Shutdown(); err != nil {
				t.Fatal(err)
			}
			manager, err := NewManager(
				Deps{Dir: h.manager.deps.Dir, Runtime: native(h.model, 100000)},
			)
			if err != nil {
				t.Fatal(err)
			}
			defer func() { _ = manager.Shutdown() }()
			recovered, err := manager.Get(s.Info().ID)
			if err != nil {
				t.Fatal(err)
			}
			recovered.mu.Lock()
			defer recovered.mu.Unlock()
			found := false
			for _, m := range recovered.state.Messages {
				if m.Role == llm.Tool && m.Text == result.Text {
					found = true
				}
			}
			if !found {
				t.Fatal("decision was not recovered from the journal")
			}
		})
	}
}
