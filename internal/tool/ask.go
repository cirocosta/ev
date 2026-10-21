package tool

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strconv"
	"strings"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/event"
)

// AskTool names the tool that asks the reader questions.
const AskTool = "ask"

// Bounds of one ask call.
const (
	maxQueries           = 4
	minOptions           = 2
	maxOptions           = 5
	maxQuestionText      = 500
	maxHintText          = 4000
	maxOptionTitle       = 100
	maxOptionDescription = 1000
	maxReplyText         = 4000
)

// Asking adds the ask tool, for a session whose reader can answer.
func (s *Set) Asking() *Set {
	s.tools = append(s.tools, askTool())
	return s
}

func askTool() Tool {
	option := `{"type":"object","properties":{` +
		`"title":{"type":"string","maxLength":100,"description":"a few words; at most 100 Unicode code points"},` +
		`"description":{"type":"string","maxLength":1000,"description":"what this option implies; at most 1000 Unicode code points"},"recommended":{"type":"boolean","description":"explicit suggestion, never preselected; several are allowed for multiple choice"}},` +
		`"required":["title"],"additionalProperties":false}`
	query := `{"type":"object","properties":{` +
		`"question":{"type":"string","maxLength":500,"description":"concise decision, at most 500 Unicode code points; put supporting context in hint"},` +
		`"hint":{"type":"string","maxLength":4000,"description":"supporting context, independent 4000 Unicode code point budget; put longer proposals in a file and reference its path"},` +
		`"options":{"type":"array","minItems":` + strconv.Itoa(minOptions) +
		`,"maxItems":` + strconv.Itoa(maxOptions) + `,"items":` + option + `},` +
		`"multiple":{"type":"boolean","description":"allow more than one option"}},` +
		`"required":["question","options"],"additionalProperties":false}`
	return Tool{
		Spec: spec(AskTool,
			"Ask the user one to four questions and wait for the answers. Give each "+
				"question two to five concrete options; the user may also answer in "+
				"their own words. Use it when a request is ambiguous or a choice would "+
				"change scope or risk, not for what reading the project answers. Keep the question concise; "+
				"use hint for context and reference a file for longer proposals. Limits count Unicode code points, independently per field.",
			`{"questions":{"type":"array","minItems":1,"maxItems":`+strconv.Itoa(maxQueries)+
				`,"items":`+query+`}}`,
			"questions"),
		Run: func(ctx context.Context, args json.RawMessage) (Result, error) {
			var request struct {
				Questions []event.Query `json:"questions"`
			}
			if err := decode(args, &request); err != nil {
				return Result{}, err
			}
			if err := CheckQueries(request.Questions); err != nil {
				return Result{}, err
			}
			call := CallFrom(ctx)
			if call.Ask == nil {
				return Result{}, failure(
					"no one can answer questions in this session; decide on your own",
				)
			}
			replies, err := call.Ask(ctx, call.ID, request.Questions)
			if ctx.Err() != nil {
				return Result{}, failure("the turn ended before the user answered")
			}
			if err != nil {
				return Result{}, err
			}
			return Result{Text: AnswerText(request.Questions, replies)}, nil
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
	}
	for _, field := range []struct {
		name, text string
		limit      int
	}{
		{"question", q.Question, maxQuestionText}, {"hint", q.Hint, maxHintText},
	} {
		if err := checkText(field.name, field.text, field.limit); err != nil {
			return err
		}
	}
	for i, o := range q.Options {
		if err := checkOption(o); err != nil {
			return fmt.Errorf("option %d: %w", i+1, err)
		}
	}
	return nil
}

func checkOption(o event.Option) error {
	if strings.TrimSpace(o.Title) == "" {
		return errors.New("title is empty")
	}
	if err := checkText("title", o.Title, maxOptionTitle); err != nil {
		return err
	}
	return checkText("description", o.Description, maxOptionDescription)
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
	if err := checkText("reply text", r.Text, maxReplyText); err != nil {
		return err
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

func checkText(field, text string, limit int) error {
	count := utf8.RuneCountInString(text)
	if count > limit {
		return fmt.Errorf(
			"%s has %d Unicode code points; limit is %d; shorten this field or put longer context in a file and reference its path",
			field,
			count,
			limit,
		)
	}
	return nil
}
