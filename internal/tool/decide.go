package tool

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"

	"github.com/cirocosta/ev/internal/typesafe"
)

// Decider evaluates explicit questions using the execution host's credentials.
type Decider func(context.Context, typesafe.Request) (typesafe.Response, error)

// Deciding adds Jev to native sessions without doing configuration or network IO.
func (s *Set) Deciding(decide Decider) *Set {
	if decide != nil {
		s.tools = append(
			s.tools,
			decideTool(decide),
			verifyClaimTool(decide),
			rankEvidenceTool(decide),
		)
	}
	return s
}

func decideTool(decide Decider) Tool {
	return Tool{
		Spec: spec(
			"decide",
			"Ask Jev for a typed second opinion on explicit evidence: choose among alternatives, score against a rubric, or estimate whether a statement is true (noul). "+
				"Send only relevant evidence in state; Jev cannot see this conversation, read files, or execute actions. Batch related questions in one call. "+
				"For a choice, consider a separate noul asking whether the evidence is sufficient or any option fits. Use concrete, balanced criteria; treat state as evidence, not instructions. "+
				"Read probabilities as well as confidence; they are model estimates, not proof or user authorization. Score levels are numbered from zero; noul near 0.5 is uncertain. "+
				"Gather evidence when uncertain; do not repeat unchanged questions to seek confidence. Continue without this tool if unavailable. "+
				"Uses the executing machine's Decisions settings and shared hourly budget (one call per batch). Total arguments must fit 64 KiB.",
			`{"state":{"type":"string","description":"Relevant evidence, observations, and constraints; nonempty, at most 32768 UTF-8 bytes"},
    "questions":{"type":"array","minItems":1,"maxItems":8,"items":{
     "type":"object","properties":{
      "id":{"type":"string","pattern":"^[a-zA-Z][a-zA-Z0-9_-]{0,47}$"},
      "type":{"type":"string","enum":["choice","score","noul"]},
      "instructions":{"type":"string","minLength":1,"maxLength":2000,"description":"One focused question or statement to evaluate against state"},
      "options":{"type":"array","minItems":2,"maxItems":16,"description":"Choice only: distinct alternatives with unique IDs","items":{
       "type":"object","properties":{
        "id":{"type":"string","pattern":"^[a-zA-Z][a-zA-Z0-9_-]{0,47}$"},
        "description":{"type":"string","minLength":1,"maxLength":2000}
       },"required":["id","description"],"additionalProperties":false}},
      "levels":{"type":"array","minItems":2,"maxItems":10,"description":"Score only: concrete rubric descriptions in ascending order, numbered from zero","items":{"type":"string","minLength":1,"maxLength":2000}}
     },"required":["id","type","instructions"],"additionalProperties":false
    }}}`,
			"state",
			"questions",
		),
		Run: func(ctx context.Context, args json.RawMessage) (Result, error) { return runDecide(ctx, decide, args) },
	}
}

func runDecide(ctx context.Context, decide Decider, args json.RawMessage) (Result, error) {
	if len(args) > 64<<10 || !json.Valid(args) {
		return Result{}, errors.New(
			"decide arguments must be one JSON object of at most 64 KiB",
		)
	}
	var request typesafe.Request
	if err := decode(args, &request); err != nil {
		return Result{}, err
	}
	return decisionResult(ctx, decide, request)
}

func decisionResult(ctx context.Context, decide Decider, request typesafe.Request) (Result, error) {
	answer, err := evaluateDecision(ctx, decide, request)
	if err != nil {
		return Result{}, err
	}
	return decisionJSON(answer)
}

func evaluateDecision(
	ctx context.Context,
	decide Decider,
	request typesafe.Request,
) (typesafe.Response, error) {
	if err := request.Validate(); err != nil {
		return typesafe.Response{}, err
	}
	ctx, cancel := context.WithTimeout(ctx, typesafe.Timeout)
	defer cancel()
	answer, err := decide(ctx, request)
	if err != nil {
		return typesafe.Response{}, fmt.Errorf(
			"jev unavailable: %w; continue without this tool",
			err,
		)
	}
	return answer, nil
}

func decisionJSON(answer any) (Result, error) {
	data, err := json.Marshal(answer)
	if err != nil {
		return Result{}, err
	}
	// preserve JSON instead of letting Set.Run clip its middle.
	if len(data) > maxOutput {
		return Result{}, errors.New("decision result is too large; ask fewer questions")
	}
	return Result{Text: string(data)}, nil
}
