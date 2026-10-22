package llm

import (
	"cmp"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"slices"
	"strings"
	"time"
)

type responseEvent struct {
	Type        string          `json:"type"`
	Delta       string          `json:"delta"`
	Arguments   string          `json:"arguments"`
	OutputIndex int             `json:"output_index"`
	Item        json.RawMessage `json:"item"`
	Code        string          `json:"code"`
	Message     string          `json:"message"`
	Error       *responseFault  `json:"error"`
	Response    struct {
		Output            json.RawMessage `json:"output"`
		Usage             codexUsage      `json:"usage"`
		Error             *responseFault  `json:"error"`
		IncompleteDetails *struct {
			Reason string `json:"reason"`
		} `json:"incomplete_details"`
	} `json:"response"`
}

// codexUsage is the usage the Responses API reports.
type codexUsage struct {
	InputTokens        int64 `json:"input_tokens"`
	OutputTokens       int64 `json:"output_tokens"`
	InputTokensDetails struct {
		CachedTokens int64 `json:"cached_tokens"`
	} `json:"input_tokens_details"`
	OutputTokensDetails struct {
		ReasoningTokens int64 `json:"reasoning_tokens"`
	} `json:"output_tokens_details"`
}

func (u codexUsage) usage() Usage {
	return Usage{
		InputTokens:       u.InputTokens,
		OutputTokens:      u.OutputTokens,
		CachedInputTokens: u.InputTokensDetails.CachedTokens,
		ReasoningTokens:   u.OutputTokensDetails.ReasoningTokens,
	}
}

type responseFault struct {
	Code    faultCode `json:"code"`
	Message string    `json:"message"`
}

// faultCode is an error code, a string or, from some providers such as
// OpenRouter, a number.
type faultCode string

func (c *faultCode) UnmarshalJSON(data []byte) error {
	var text string
	if json.Unmarshal(data, &text) == nil {
		*c = faultCode(text)
		return nil
	}
	var number json.Number
	if err := json.Unmarshal(data, &number); err != nil {
		return err
	}
	*c = faultCode(number)
	return nil
}

// codexStream accumulates one streamed response.
type codexStream struct {
	model    string
	stream   Stream
	text     strings.Builder
	items    map[int]responseItem
	usage    Usage
	thinking bool
	complete bool
	// observed is set by output that makes a retry unsafe.
	observed bool
	// start is when the call started; first, when output first arrived.
	start, first time.Time
}

func (s *codexStream) consume(data []byte) (bool, error) {
	var event responseEvent
	if err := json.Unmarshal(data, &event); err != nil {
		return false, fmt.Errorf("decode codex event: %w", err)
	}
	// only lifecycle bookkeeping and explicit failures are safe to retry;
	// anything else may have reached the caller or started provider work.
	switch event.Type {
	case "response.created", "response.queued", "response.in_progress",
		"response.failed", "error":
	default:
		if !s.observed {
			s.first = time.Now()
		}
		s.observed = true
	}
	switch event.Type {
	case "response.output_text.delta", "response.refusal.delta":
		s.text.WriteString(event.Delta)
		s.stream.Text(event.Delta)
	case "response.reasoning_text.delta", "response.reasoning_summary_text.delta":
		s.signalThinking()
	case "response.output_item.added", "response.output_item.done":
		return false, s.recordItem(event.OutputIndex, event.Item, event.Type)
	case "response.function_call_arguments.delta", "response.function_call_arguments.done":
		return false, s.recordArguments(event)
	case "response.completed":
		s.usage = event.Response.Usage.usage()
		err := s.recordFinal(event.Response.Output)
		s.complete = err == nil
		return true, err
	case "response.failed", "response.incomplete", "error":
		s.usage = event.Response.Usage.usage()
		return true, terminalError(event)
	}
	return false, nil
}

// signalThinking reports hidden reasoning once per stream.
func (s *codexStream) signalThinking() {
	if !s.thinking {
		s.thinking = true
		s.stream.Thinking()
	}
}

func (s *codexStream) recordItem(index int, raw json.RawMessage, kind string) error {
	if index < 0 || index >= 256 {
		return errors.New("codex output index exceeds limit")
	}
	var item responseItem
	if err := json.Unmarshal(raw, &item); err != nil {
		return fmt.Errorf("decode codex item: %w", err)
	}
	if item.Type == "reasoning" && kind == "response.output_item.added" {
		s.signalThinking()
	}
	if kind != "response.output_item.added" {
		// responseEvent owns raw; it is immutable after decoding.
		item.replay = raw
	}
	s.items[index] = item
	return nil
}

func (s *codexStream) recordArguments(event responseEvent) error {
	item := s.items[event.OutputIndex]
	if item.Type != "function_call" {
		return errors.New("function arguments have no preceding call")
	}
	if event.Type == "response.function_call_arguments.done" {
		item.Arguments, item.streamed = event.Arguments, nil
	} else {
		// appending to a string would copy all of it on every delta.
		if item.streamed == nil {
			item.streamed = []byte(item.Arguments)
		}
		item.streamed = append(item.streamed, event.Delta...)
	}
	if max(len(item.Arguments), len(item.streamed)) > 4<<20 {
		return errors.New("function arguments exceed byte limit")
	}
	s.items[event.OutputIndex] = item
	return nil
}

func (s *codexStream) recordFinal(raw json.RawMessage) error {
	var output []json.RawMessage
	if raw != nil {
		if err := json.Unmarshal(raw, &output); err != nil {
			return fmt.Errorf("decode codex output: %w", err)
		}
		clear(s.items)
		s.text.Reset()
	}
	for index, item := range output {
		if err := s.recordItem(index, item, "response.completed"); err != nil {
			return err
		}
	}
	return nil
}

// response orders output by index. completed message text is authoritative;
// deltas supply text only when no completed message is available.
func (s *codexStream) response() Response {
	indices := slices.Sorted(maps.Keys(s.items))
	message, full := s.message(indices)
	message.Replay = s.replay(indices, full)
	return Response{Message: message, Usage: s.usage, Stats: s.stats()}
}

// message projects output for clients and for providers that cannot replay it.
func (s *codexStream) message(indices []int) (Message, bool) {
	message := Message{Role: Assistant, Text: s.text.String()}
	var final strings.Builder
	completedMessage := false
	full := s.complete && len(s.items) > 0
	for _, index := range indices {
		item := s.items[index]
		switch item.Type {
		case "function_call":
			message.ToolCalls = append(message.ToolCalls, item.call())
		case "message":
			message.Phase = item.Phase
			final.WriteString(item.text())
			completedMessage = completedMessage || item.replay != nil
		}
		full = full && item.replay != nil
	}
	if completedMessage {
		message.Text = final.String()
	}
	// a delta-only stream has no complete message item to replace its text.
	full = full && (completedMessage || message.Text == "")
	return message, full
}

func (item responseItem) text() string {
	var text strings.Builder
	for _, part := range item.Content {
		text.WriteString(part.Text)
		text.WriteString(part.Refusal)
	}
	return text.String()
}

func (s *codexStream) replay(indices []int, full bool) *Replay {
	var replay []json.RawMessage
	for _, index := range indices {
		item := s.items[index]
		switch {
		case item.replay == nil:
		case full && item.Type == "function_call":
			// the call's arguments are stored once, in the message's calls.
			replay = append(replay, withoutArguments(item.replay))
		case full || item.Type == "reasoning":
			replay = append(replay, item.replay)
		}
	}
	if len(replay) != 0 {
		provider := "codex"
		if full {
			provider = codexOutputReplay
		}
		return &Replay{Provider: provider, Model: s.model, Items: replay}
	}
	return nil
}

// call is the tool call of a function call item, with the arguments
// streamed so far when they never arrived whole.
func (item responseItem) call() ToolCall {
	arguments := json.RawMessage(item.Arguments)
	if item.streamed != nil {
		arguments = item.streamed
	}
	return ToolCall{ID: item.CallID, Name: item.Name, Arguments: arguments}
}

// stats measures the first output from the start of the call.
func (s *codexStream) stats() Stats {
	if s.first.IsZero() {
		return Stats{}
	}
	return Stats{FirstOutput: s.first.Sub(s.start)}
}

func terminalError(event responseEvent) error {
	fault := cmp.Or(event.Error, event.Response.Error)
	if fault == nil && event.Code != "" {
		fault = &responseFault{Code: faultCode(event.Code), Message: event.Message}
	}
	if fault != nil {
		return &apiError{code: string(fault.Code), message: fault.Message}
	}
	if details := event.Response.IncompleteDetails; details != nil {
		return fmt.Errorf("codex response incomplete: %s", details.Reason)
	}
	return fmt.Errorf("codex response ended with %s: %s", event.Type, event.Message)
}

// withoutArguments drops a function call's arguments, which the message's
// tool call already holds; the request puts them back. The type leads, so a
// request finds the calls without reading through other items.
func withoutArguments(raw json.RawMessage) json.RawMessage {
	var fields map[string]json.RawMessage
	if json.Unmarshal(raw, &fields) != nil {
		return raw
	}
	delete(fields, "arguments")
	delete(fields, "type")
	rest, err := json.Marshal(fields)
	if err != nil {
		return raw
	}
	out := append(json.RawMessage(nil), callPrefix...)
	if len(rest) > 2 {
		out = append(out, ',')
		out = append(out, rest[1:len(rest)-1]...)
	}
	return append(out, '}')
}
