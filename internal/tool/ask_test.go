package tool

import (
	"encoding/json"
	"fmt"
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

func TestAskIndependentUnicodeLimits(t *testing.T) {
	q := event.Query{
		Question: strings.Repeat("界", 500),
		Hint:     strings.Repeat("界", 4000),
		Options: []event.Option{
			{Title: strings.Repeat("界", 100), Description: strings.Repeat("界", 1000)},
			{Title: "b"},
		},
	}
	if err := CheckQueries([]event.Query{q}); err != nil {
		t.Fatal(err)
	}
	for _, test := range []struct {
		name   string
		change func(*event.Query)
	}{
		{"question", func(q *event.Query) { q.Question += "界" }},
		{"hint", func(q *event.Query) { q.Hint += "界" }},
		{"title", func(q *event.Query) { q.Options[0].Title += "界" }},
		{"description", func(q *event.Query) { q.Options[0].Description += "界" }},
	} {
		t.Run(test.name, func(t *testing.T) {
			c := q
			c.Options = append([]event.Option(nil), q.Options...)
			test.change(&c)
			if err := CheckQueries(
				[]event.Query{c},
			); err == nil || !strings.Contains(err.Error(), test.name) ||
				!strings.Contains(err.Error(), "code points") {
				t.Fatalf("error = %v", err)
			}
		})
	}
	if err := CheckReplies(
		[]event.Query{q},
		[]event.Reply{{Text: strings.Repeat("界", 4000)}},
	); err != nil {
		t.Fatal(err)
	}
	if err := CheckReplies(
		[]event.Query{q},
		[]event.Reply{{Text: strings.Repeat("界", 4001)}},
	); err == nil {
		t.Fatal("accepted oversized reply")
	}
}

func TestAskSchemaMatchesLimits(t *testing.T) {
	var schema struct {
		Properties struct {
			Questions struct {
				Items struct {
					Properties map[string]json.RawMessage `json:"properties"`
				} `json:"items"`
			} `json:"questions"`
		} `json:"properties"`
	}
	if err := json.Unmarshal(askTool().Spec.Parameters, &schema); err != nil {
		t.Fatal(err)
	}
	props := schema.Properties.Questions.Items.Properties
	var options struct {
		Items struct {
			Properties map[string]json.RawMessage `json:"properties"`
		} `json:"items"`
	}
	if err := json.Unmarshal(props["options"], &options); err != nil {
		t.Fatal(err)
	}
	for _, field := range []struct {
		name  string
		limit int
		raw   json.RawMessage
	}{
		{"question", 500, props["question"]},
		{"hint", 4000, props["hint"]},
		{"title", 100, options.Items.Properties["title"]},
		{"description", 1000, options.Items.Properties["description"]},
	} {
		t.Run(field.name, func(t *testing.T) {
			var value struct {
				MaxLength   int    `json:"maxLength"`
				Description string `json:"description"`
			}
			if err := json.Unmarshal(field.raw, &value); err != nil {
				t.Fatal(err)
			}
			if value.MaxLength != field.limit ||
				!strings.Contains(value.Description, fmt.Sprint(field.limit)) {
				t.Fatalf("schema = %+v", value)
			}
		})
	}
	if len(options.Items.Properties["recommended"]) == 0 {
		t.Fatal("missing recommended schema")
	}
}

func TestMultipleRepliesAndUnicodeError(t *testing.T) {
	q := event.Query{Multiple: true, Options: []event.Option{{Title: "a"}, {Title: "b"}}}
	if err := CheckReplies([]event.Query{q}, []event.Reply{{Options: []int{0, 1}}}); err != nil {
		t.Fatal(err)
	}
	if err := CheckReplies([]event.Query{q}, []event.Reply{{Options: []int{0, 0}}}); err == nil {
		t.Fatal("duplicate accepted")
	}
	err := CheckReplies([]event.Query{q}, []event.Reply{{Text: strings.Repeat("界", 4001)}})
	for _, part := range []string{"reply text", "4001", "4000", "shorten"} {
		if err == nil || !strings.Contains(err.Error(), part) {
			t.Fatalf("error = %v", err)
		}
	}
}
