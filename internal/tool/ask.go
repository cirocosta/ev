package tool

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strconv"
	"strings"

	"github.com/cirocosta/ev/internal/event"
)

// AskTool names the tool that asks the reader questions.
const AskTool = "ask"

// Bounds of one ask call.
const (
	maxQueries   = 4
	minOptions   = 2
	maxOptions   = 5
	maxAskText   = 1000
	maxReplyText = 4000
)

// Asking adds the ask tool, for a session whose reader can answer.
func (s *Set) Asking() *Set {
	s.tools = append(s.tools, askTool())
	return s
}

func askTool() Tool {
	option := `{"type":"object","properties":{` +
		`"title":{"type":"string","description":"a few words"},` +
		`"description":{"type":"string","description":"one short sentence on what it implies"}},` +
		`"required":["title"],"additionalProperties":false}`
	query := `{"type":"object","properties":{` +
		`"question":{"type":"string"},` +
		`"hint":{"type":"string","description":"one short line of context"},` +
		`"options":{"type":"array","minItems":` + strconv.Itoa(minOptions) +
		`,"maxItems":` + strconv.Itoa(maxOptions) + `,"items":` + option + `},` +
		`"multiple":{"type":"boolean","description":"allow more than one option"}},` +
		`"required":["question","options"],"additionalProperties":false}`
	return Tool{
		Spec: spec(AskTool,
			"Ask the user one to four questions and wait for the answers. Give each "+
				"question two to five concrete options; the user may also answer in "+
				"their own words. Use it when a request is ambiguous or a choice would "+
				"change scope or risk, not for what reading the project answers.",
			`{"questions":{"type":"array","minItems":1,"maxItems":`+strconv.Itoa(maxQueries)+
				`,"items":`+query+`}}`,
			"questions"),
		Run: func(ctx context.Context, args json.RawMessage) (string, *event.Facts, error) {
			var request struct {
				Questions []event.Query `json:"questions"`
			}
			if err := decode(args, &request); err != nil {
				return "", nil, err
			}
			if err := CheckQueries(request.Questions); err != nil {
				return "", nil, err
			}
			call := CallFrom(ctx)
			if call.Ask == nil {
				return "", nil, failure(
					"no one can answer questions in this session; decide on your own",
				)
			}
			replies, err := call.Ask(ctx, call.ID, request.Questions)
			if ctx.Err() != nil {
				return "", nil, failure("the turn ended before the user answered")
			}
			if err != nil {
				return "", nil, err
			}
			return AnswerText(request.Questions, replies), nil, nil
		},
	}
}

// CheckQueries accepts one to four questions with two to five titled
// options each.
func CheckQueries(queries []event.Query) error {
	if len(queries) == 0 || len(queries) > maxQueries {
		return fmt.Errorf("ask 1 to %d questions", maxQueries)
	}
	for i, q := range queries {
		if err := checkQuery(q); err != nil {
			return fmt.Errorf("question %d: %w", i+1, err)
		}
	}
	return nil
}

func checkQuery(q event.Query) error {
	switch {
	case strings.TrimSpace(q.Question) == "":
		return errors.New("the question is empty")
	case len(q.Options) < minOptions || len(q.Options) > maxOptions:
		return fmt.Errorf("give %d to %d options", minOptions, maxOptions)
	case len(q.Question)+len(q.Hint) > maxAskText:
		return fmt.Errorf("the question and hint exceed %d bytes", maxAskText)
	}
	for _, o := range q.Options {
		if strings.TrimSpace(o.Title) == "" || len(o.Title)+len(o.Description) > maxAskText {
			return fmt.Errorf(
				"each option needs a title, at most %d bytes with its description",
				maxAskText,
			)
		}
	}
	return nil
}

// CheckReplies accepts one reply per query whose options exist, are not
// repeated, and are at most one where the query allows one.
func CheckReplies(queries []event.Query, replies []event.Reply) error {
	if len(replies) != len(queries) {
		return fmt.Errorf("give %d replies, one per question", len(queries))
	}
	for i, r := range replies {
		if err := checkReply(queries[i], r); err != nil {
			return fmt.Errorf("reply %d: %w", i+1, err)
		}
	}
	return nil
}

func checkReply(q event.Query, r event.Reply) error {
	if len(r.Options) > 1 && !q.Multiple {
		return errors.New("the question allows one option")
	}
	if len(r.Text) > maxReplyText {
		return fmt.Errorf("the text exceeds %d bytes", maxReplyText)
	}
	seen := make(map[int]bool)
	for _, o := range r.Options {
		if o < 0 || o >= len(q.Options) || seen[o] {
			return fmt.Errorf("option %d does not exist or repeats", o)
		}
		seen[o] = true
	}
	return nil
}

// AnswerText describes the replies to queries in plain words for the
// model.
func AnswerText(queries []event.Query, replies []event.Reply) string {
	var b strings.Builder
	b.WriteString("The user answered:\n")
	for i, q := range queries {
		var r event.Reply
		if i < len(replies) {
			r = replies[i]
		}
		fmt.Fprintf(&b, "\n%d. %s\n", i+1, strings.TrimSpace(q.Question))
		writeReply(&b, q, r)
	}
	return strings.TrimRight(b.String(), "\n")
}

func writeReply(b *strings.Builder, q event.Query, r event.Reply) {
	for _, o := range r.Options {
		option := q.Options[o]
		fmt.Fprintf(b, "   Chose: %s", option.Title)
		if option.Description != "" {
			fmt.Fprintf(b, " (%s)", option.Description)
		}
		b.WriteString("\n")
	}
	text := strings.TrimSpace(r.Text)
	switch {
	case text != "":
		fmt.Fprintf(b, "   Wrote: %s\n", text)
	case len(r.Options) == 0:
		b.WriteString("   No answer; decide on your own.\n")
	}
}
