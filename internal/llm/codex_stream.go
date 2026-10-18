package llm

import (
	"cmp"
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"slices"
	"strings"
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
		Usage             Usage             `json:"usage"`
		Error             *responseFault    `json:"error"`
		IncompleteDetails *struct {
			Reason string `json:"reason"`
		} `json:"incomplete_details"`
	} `json:"response"`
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
	replay   map[int]json.RawMessage
	usage    Usage
	thinking bool
	// observed is set by output that makes a retry unsafe.
	observed bool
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
		s.usage = event.Response.Usage
		return true, s.recordFinal(event.Response.Output)
	case "response.failed", "response.incomplete", "error":
		s.usage = event.Response.Usage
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
	s.items[index] = item
	switch {
	case item.Type != "reasoning":
	case kind == "response.output_item.added":
		s.signalThinking()
	default:
		s.replay[index] = append(json.RawMessage(nil), raw...)
	}
	return nil
}

func (s *codexStream) recordArguments(event responseEvent) error {
	item := s.items[event.OutputIndex]
	if item.Type != "function_call" {
		return errors.New("function arguments have no preceding call")
	}
	if event.Type == "response.function_call_arguments.done" {
		item.Arguments = event.Arguments
	} else {
		item.Arguments += event.Delta
	}
	if len(item.Arguments) > 4<<20 {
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
			message.ToolCalls = append(message.ToolCalls, ToolCall{
				ID:        item.CallID,
				Name:      item.Name,
				Arguments: json.RawMessage(item.Arguments),
			})
		case "message":
			for _, part := range item.Content {
				final.WriteString(part.Text + part.Refusal)
			}
		}
		if raw, found := s.replay[index]; found {
			replay = append(replay, raw)
		}
	}
	if message.Text == "" {
		message.Text = final.String()
	}
	if len(replay) != 0 {
		message.Replay = &Replay{Model: s.model, Items: replay}
	}
	return Response{Message: message, Usage: s.usage}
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
