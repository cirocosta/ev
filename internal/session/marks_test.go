package session

import (
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

// answerMarks runs a turn that runs a shell command and answers with a
// ref to it, and returns the answer's marks and the instructions.
func answerMarks(t *testing.T, annotations bool) ([]event.Mark, string) {
	t.Helper()
	h := newHarness(t, call("shell", `{"action":"run","command":"echo hi"}`),
		say("It [printed hi](ev:ref/sh1)."))
	h.manager.deps.Annotations = annotations
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "say hi")
	await(t, sub, event.TypeTurnEnd)
	messages := s.snapshot().Messages
	return messages[len(messages)-1].Marks, h.model.request(0).Instructions
}

func TestAnswersCarryMarksWhenAnnotationsAreOn(t *testing.T) {
	marks, instructions := answerMarks(t, true)
	if len(marks) != 1 || marks[0].Ref != "sh1" || len(marks[0].Calls) != 1 ||
		marks[0].Calls[0] != "c-shell" {
		t.Fatalf("marks = %+v", marks)
	}
	if !strings.Contains(instructions, "ev:ref/") {
		t.Error("the instructions do not ask for refs")
	}
}

func TestAnswersCarryNoMarksByDefault(t *testing.T) {
	marks, instructions := answerMarks(t, false)
	if marks != nil || strings.Contains(instructions, "ev:ref/") {
		t.Fatalf("marks = %+v; refs asked: %v", marks, strings.Contains(instructions, "ev:ref/"))
	}
}
