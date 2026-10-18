package session

import (
	"errors"
	"slices"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

const askArgs = `{"questions":[` +
	`{"question":"Which framework?","options":[{"title":"React","description":"hooks"},{"title":"Vue"}]},` +
	`{"question":"Which checks?","multiple":true,"options":[{"title":"lint"},{"title":"tests"},{"title":"types"}]}]}`

func TestAskWaitsForAnAnswer(t *testing.T) {
	h := newHarness(t, call(tool.AskTool, askArgs), say("done"))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "add a page")
	question := await(t, sub, event.TypeQuestion).Question
	if question.CallID != "c-ask" || len(question.Questions) != 2 {
		t.Fatalf("question = %+v", question)
	}
	if status := s.Info().Status; status != StatusQuestion {
		t.Fatalf("status = %s", status)
	}
	replies := []event.Reply{{Options: []int{0}}, {Options: []int{1, 2}, Text: "and e2e"}}
	err := s.Answer("b", event.Answer{Question: question.ID, Answers: replies})
	if !errors.Is(err, ErrNotController) {
		t.Fatalf("answer from another client: %v", err)
	}
	bad := []event.Reply{{Options: []int{0, 1}}, {}}
	if err := s.Answer("a", event.Answer{Question: question.ID, Answers: bad}); err == nil {
		t.Fatal("accepted two options for a single choice")
	}
	if err := s.Answer("a", event.Answer{Question: question.ID, Answers: replies}); err != nil {
		t.Fatal(err)
	}
	// a second answer is ignored.
	if err := s.Answer("a", event.Answer{Question: question.ID, Answers: replies}); err != nil {
		t.Fatal(err)
	}
	await(t, sub, event.TypeTurnEnd)
	if n := countType(s, event.TypeAnswer); n != 1 {
		t.Fatalf("%d answers, want 1", n)
	}
	result := lastTool(h.model.request(1).Messages)
	for _, want := range []string{
		"1. Which framework?", "Chose: React (hooks)", "Chose: tests", "Chose: types", "Wrote: and e2e",
	} {
		if !strings.Contains(result, want) {
			t.Fatalf("result lacks %q:\n%s", want, result)
		}
	}
}

func TestInterruptWithdrawsAQuestion(t *testing.T) {
	h := newHarness(t, call(tool.AskTool, askArgs))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "add a page")
	question := await(t, sub, event.TypeQuestion).Question
	if err := s.Interrupt("a", s.snapshot().Turn); err != nil {
		t.Fatal(err)
	}
	answer := await(t, sub, event.TypeAnswer).Answer
	if answer.Question != question.ID || answer.Reason == "" || len(answer.Answers) != 0 {
		t.Fatalf("answer = %+v", answer)
	}
	if end := await(t, sub, event.TypeTurnEnd).TurnEnd; end.Status != event.Interrupted {
		t.Fatalf("turn end = %+v", end)
	}
	state := s.snapshot()
	if state.Question != nil || len(state.OpenCalls()) != 0 {
		t.Fatalf("question %+v, open calls %+v", state.Question, state.OpenCalls())
	}
	// an answer after the withdrawal is ignored.
	err := s.Answer("a", event.Answer{Question: question.ID, Answers: []event.Reply{{}, {}}})
	if err != nil || countType(s, event.TypeAnswer) != 1 {
		t.Fatalf("late answer: %v", err)
	}
}

func TestAChildCannotAsk(t *testing.T) {
	h := newHarness(t)
	parent := &event.Parent{Session: event.NewID(), Call: "c1"}
	child := h.createChild(event.FullAccess, parent)
	if slices.ContainsFunc(
		child.tools.Specs(),
		func(s llm.ToolSpec) bool { return s.Name == tool.AskTool },
	) {
		t.Fatal("a child session offers the ask tool")
	}
	if !slices.ContainsFunc(h.create(event.FullAccess).tools.Specs(), func(s llm.ToolSpec) bool {
		return s.Name == tool.AskTool
	}) {
		t.Fatal("a session lacks the ask tool")
	}
}

func lastTool(messages []llm.Message) string {
	for i := len(messages) - 1; i >= 0; i-- {
		if messages[i].Role == llm.Tool {
			return messages[i].Text
		}
	}
	return ""
}
