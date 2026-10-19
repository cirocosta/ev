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
		Output            []json.RawMessage `json:"output"`
		Usage             codexUsage        `json:"usage"`
		Error             *responseFault    `json:"error"`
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
	Code    string `json:"code"`
	Message string `json:"message"`
}

// codexStream accumulates one streamed response.
type codexStream struct {
	model    string
	stream   Stream
	text     strings.Builder
	items    map[int]responseItem
	usage    Usage
	thinking bool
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
		return true, s.recordFinal(event.Response.Output)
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
	switch {
	case item.Type != "reasoning":
	case kind == "response.output_item.added":
		s.signalThinking()
	default:
		item.replay = append(json.RawMessage(nil), raw...)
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

func (s *codexStream) recordFinal(output []json.RawMessage) error {
	for index, item := range output {
		if err := s.recordItem(index, item, "response.completed"); err != nil {
			return err
		}
	}
	return nil
}

// response orders tool calls and replay items by output index. text comes
// from deltas, or from final message items when nothing was streamed.
func (s *codexStream) response() Response {
	message := Message{Role: Assistant, Text: s.text.String()}
	var final strings.Builder
	var replay []json.RawMessage
	for _, index := range slices.Sorted(maps.Keys(s.items)) {
		item := s.items[index]
		switch item.Type {
		case "function_call":
			message.ToolCalls = append(message.ToolCalls, item.call())
		case "message":
			for _, part := range item.Content {
				final.WriteString(part.Text + part.Refusal)
			}
		}
		if item.replay != nil {
			replay = append(replay, item.replay)
		}
	}
	if message.Text == "" {
		message.Text = final.String()
	}
	if len(replay) != 0 {
		message.Replay = &Replay{Model: s.model, Items: replay}
	}
	return Response{Message: message, Usage: s.usage, Stats: s.stats()}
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
		fault = &responseFault{Code: event.Code, Message: event.Message}
	}
	if fault != nil {
		return &apiError{code: fault.Code, message: fault.Message}
	}
	if details := event.Response.IncompleteDetails; details != nil {
		return fmt.Errorf("codex response incomplete: %s", details.Reason)
	}
	return fmt.Errorf("codex response ended with %s: %s", event.Type, event.Message)
}
