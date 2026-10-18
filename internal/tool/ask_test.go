package tool

import (
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func TestCheckQueriesBoundsQuestionsAndOptions(t *testing.T) {
	two := []event.Option{{Title: "a"}, {Title: "b"}}
	for name, queries := range map[string][]event.Query{
		"none":        nil,
		"five":        {{Question: "q", Options: two}, {Question: "q", Options: two}, {Question: "q", Options: two}, {Question: "q", Options: two}, {Question: "q", Options: two}},
		"one option":  {{Question: "q", Options: two[:1]}},
		"empty title": {{Question: "q", Options: []event.Option{{Title: "a"}, {Title: " "}}}},
		"no question": {{Options: two}},
		"six options": {{Question: "q", Options: append(append(append([]event.Option{}, two...), two...), two...)}},
	} {
		if CheckQueries(queries) == nil {
			t.Errorf("%s: accepted", name)
		}
	}
	if err := CheckQueries([]event.Query{{Question: "q", Options: two}}); err != nil {
		t.Fatal(err)
	}
}

func TestAnswerTextSaysWhenNothingWasChosen(t *testing.T) {
	queries := []event.Query{
		{Question: "Which?", Options: []event.Option{{Title: "a"}, {Title: "b"}}},
	}
	text := AnswerText(queries, []event.Reply{{}})
	if !strings.Contains(text, "1. Which?") || !strings.Contains(text, "No answer") {
		t.Fatalf("text = %q", text)
	}
}
