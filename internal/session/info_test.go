package session

import (
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/tool"
)

// a listing shows what waits for the reader, so that it can be answered
// without opening the session.
func TestInfoCarriesWhatWaits(t *testing.T) {
	h := newHarness(t,
		call("shell", `{"action":"run","command":"make test\nmake lint"}`),
		call(tool.AskTool, askArgs),
		say("done"))
	s := h.create(event.Ask)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "check")
	approval := await(t, sub, event.TypeApproval).Approval
	info := s.Info()
	if info.Status != StatusApproval || info.Approval == nil ||
		info.Approval.ID != approval.ID || info.Approval.Tool != "shell" ||
		info.Approval.Hint != "make test make lint" || info.Started.IsZero() ||
		info.Turn == "" {
		t.Fatalf("info = %+v, approval %+v", info, info.Approval)
	}
	if err := s.Decide("a", event.Decision{Approval: approval.ID}); err != nil {
		t.Fatal(err)
	}
	question := await(t, sub, event.TypeQuestion).Question
	info = s.Info()
	if info.Approval != nil || info.Question == nil || info.Question.ID != question.ID ||
		info.Question.Questions[0].Options[1].Title != "Vue" {
		t.Fatalf("info = %+v", info)
	}
	replies := []event.Reply{{Options: []int{0}}, {Options: []int{1}}}
	if err := s.Answer("a", event.Answer{Question: question.ID, Answers: replies}); err != nil {
		t.Fatal(err)
	}
	await(t, sub, event.TypeTurnEnd)
	info = s.Info()
	if info.Question != nil || info.Turn != "" || info.Ended == nil ||
		info.Ended.Status != event.Done ||
		info.Model != "fake" {
		t.Fatalf("info = %+v", info)
	}
}

// a failed turn shows its error, also in a listing read from the log.
func TestListCarriesTheLastTurnEnd(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "fail")
	await(t, sub, event.TypeTurnEnd)
	if ended := s.Info().Ended; ended == nil || ended.Status != event.Failed ||
		ended.Error == "" || ended.Time.IsZero() {
		t.Fatalf("ended = %+v", ended)
	}
	other := newHarness(t)
	other.manager.deps.Dir = h.manager.deps.Dir
	infos, err := other.manager.List()
	if err != nil || len(infos) != 1 || infos[0].Ended == nil ||
		infos[0].Ended.Status != event.Failed || infos[0].Model != "fake" {
		t.Fatalf("list = %+v, %v", infos, err)
	}
}
