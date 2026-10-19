package session

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func writeSkill(t *testing.T, root, name, body string) string {
	t.Helper()
	path := filepath.Join(root, name, "SKILL.md")
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(body), 0o600); err != nil {
		t.Fatal(err)
	}
	canonical, err := filepath.EvalSymlinks(path)
	if err != nil {
		t.Fatal(err)
	}
	return canonical
}

func TestSkillToolAndReplayUseRecordedCatalog(t *testing.T) {
	h := newHarness(t)
	path := writeSkill(t, filepath.Join(h.dir, "skills"), "review", "ON_DEMAND_BODY")
	h.model.steps = []step{call("skill", `{"location":`+quote(path)+`}`), say("done")}
	s := h.create(event.Ask)
	id := s.Info().ID
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "review this code")
	if end := await(t, sub, event.TypeTurnEnd); end.TurnEnd.Status != event.Done {
		t.Fatalf("turn: %+v", end.TurnEnd)
	}
	if got := h.model.request(1).Messages; got[len(got)-1].Text != "ON_DEMAND_BODY" {
		t.Fatalf("tool result: %+v", got)
	}
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(path); err != nil {
		t.Fatal(err)
	}
	other := newHarness(t, say("resumed"))
	other.manager.deps.Dir = h.manager.deps.Dir
	resumed, err := other.manager.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	sub = subscribe(t, resumed)
	sub.Replay = nil
	submit(t, resumed, "a", event.Queue, "continue")
	await(t, sub, event.TypeTurnEnd)
	request := other.model.request(0)
	if !strings.Contains(request.Instructions, path) {
		t.Fatal("recovery lost catalog")
	}
	var found bool
	for _, message := range request.Messages {
		found = found || message.Text == "ON_DEMAND_BODY"
	}
	if !found {
		t.Fatal("recovery lost loaded tool result")
	}
}

func quote(text string) string {
	data, _ := json.Marshal(text)
	return string(data)
}

func TestRequestedSkillSurvivesCompactionAndSourceDeletion(t *testing.T) {
	for _, forced := range []bool{false, true} {
		t.Run(map[bool]string{false: "estimated", true: "forced"}[forced], func(t *testing.T) {
			h := newHarness(t)
			path := writeSkill(t, filepath.Join(h.dir, "skills"), "review", "STABLE_SKILL_BODY")
			large := filepath.Join(h.dir, "large")
			if err := os.WriteFile(large, []byte(strings.Repeat("x", 48<<10)), 0o600); err != nil {
				t.Fatal(err)
			}
			if !forced {
				h.manager.deps.Window = func(string) int { return 16000 }
			}
			h.model.steps = append(h.model.steps, call("read_file", `{"path":"large"}`))
			if forced {
				h.model.steps = append(
					h.model.steps,
					func(context.Context, llm.Request, llm.Stream) (llm.Response, error) {
						if err := os.Remove(path); err != nil {
							t.Fatal(err)
						}
						return llm.Response{}, llm.ErrContextLimit
					},
				)
			}
			h.model.steps = append(h.model.steps,
				func(context.Context, llm.Request, llm.Stream) (llm.Response, error) {
					if !forced {
						if err := os.Remove(path); err != nil {
							t.Fatal(err)
						}
					}
					return llm.Response{
						Message: llm.Message{Role: llm.Assistant, Text: "summarized"},
					}, nil
				}, say("done"))
			s := h.create(event.FullAccess)
			sub := subscribe(t, s)
			submit(t, s, "a", event.Queue, "use $review")
			if end := await(t, sub, event.TypeTurnEnd); end.TurnEnd.Status != event.Done {
				t.Fatalf("turn: %+v", end.TurnEnd)
			}
			// fake consumes its steps; the final request is the last recorded one.
			h.model.mu.Lock()
			request := h.model.requests[len(h.model.requests)-1]
			h.model.mu.Unlock()
			if request.Messages[0].Text != "Summary of the earlier conversation:\nsummarized" {
				t.Fatalf("no compaction: %+v", request.Messages)
			}
			if !strings.Contains(
				request.Messages[len(request.Messages)-1].Text,
				"STABLE_SKILL_BODY",
			) {
				t.Fatalf("missing restored body: %+v", request.Messages)
			}
		})
	}
}

func TestSteeringLoadsNamedSkillAtNextStep(t *testing.T) {
	started, release := make(chan struct{}), make(chan struct{})
	h := newHarness(t, hold("working", started, release), say("done"))
	writeSkill(t, filepath.Join(h.dir, "skills"), "review", "STEERED_BODY")
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "inspect this project")
	<-started
	submit(t, s, "a", event.Steer, "use $review twice: $review")
	close(release)
	await(t, sub, event.TypeTurnEnd)
	request := h.model.request(1)
	count := 0
	for _, message := range request.Messages {
		if strings.Contains(message.Text, "STEERED_BODY") {
			count++
		}
	}
	if count != 1 {
		t.Fatalf("got %d skill deliveries", count)
	}
}

func TestSkillsAdvertisedAndExplicitlyLoaded(t *testing.T) {
	h := newHarness(t, say("done"))
	path := writeSkill(
		t,
		filepath.Join(h.dir, ".agents", "skills"),
		"review",
		"---\nname: review\ndescription: Review changed code.\n---\nUse the REVIEW_BODY procedure.\n",
	)
	writeSkill(
		t,
		filepath.Join(h.dir, ".agents", "skills"),
		"unused",
		"---\ndescription: Unused.\n---\nUNUSED_BODY\n",
	)
	s := h.create(event.Ask)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "please use $review")
	end := await(t, sub, event.TypeTurnEnd)
	if end.TurnEnd.Status != event.Done {
		t.Fatalf("turn: %+v", end.TurnEnd)
	}
	request := h.model.request(0)
	if !strings.Contains(request.Instructions, path) ||
		!strings.Contains(request.Instructions, "Review changed code.") {
		t.Fatalf("skill catalog missing from instructions: %s", request.Instructions)
	}
	if strings.Contains(request.Instructions, "REVIEW_BODY") {
		t.Fatal("body eagerly loaded into system instructions")
	}
	var context strings.Builder
	for _, message := range request.Messages {
		context.WriteString(message.Text)
	}
	if !strings.Contains(context.String(), "REVIEW_BODY") ||
		strings.Contains(context.String(), "UNUSED_BODY") {
		t.Fatalf("explicit skill context: %s", context.String())
	}
}
