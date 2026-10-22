package llm

import (
	"encoding/json"
	"errors"
	"fmt"
	"maps"
	"math"
	"slices"
	"strings"
	"time"
)

type chatReasoning struct {
	Reasoning string `json:"reasoning,omitzero"`
	Content   string `json:"reasoning_content,omitzero"`
}

type chatChunk struct {
	Choices []chatChoice `json:"choices"`
	Usage   *struct {
		Input        int64 `json:"prompt_tokens"`
		Output       int64 `json:"completion_tokens"`
		InputDetails struct {
			Cached int64 `json:"cached_tokens"`
		} `json:"prompt_tokens_details"`
		OutputDetails struct {
			Reasoning int64 `json:"reasoning_tokens"`
		} `json:"completion_tokens_details"`
		// Cost is what OpenRouter charged, in US dollars.
		Cost float64 `json:"cost"`
	} `json:"usage"`
	Error *responseFault `json:"error"`
}

type chatChoice struct {
	Index  *int       `json:"index"`
	Delta  *chatDelta `json:"delta"`
	Finish *string    `json:"finish_reason"`
}

type chatDelta struct {
	Role             string           `json:"role"`
	Content          string           `json:"content"`
	Refusal          string           `json:"refusal"`
	Reasoning        string           `json:"reasoning"`
	ReasoningContent string           `json:"reasoning_content"`
	Calls            []chatCallDelta  `json:"tool_calls"`
	LegacyCall       *json.RawMessage `json:"function_call"`
	Audio            *json.RawMessage `json:"audio"`
}

type chatCallDelta struct {
	Index    *int         `json:"index"`
	ID       string       `json:"id"`
	Type     string       `json:"type"`
	Function chatFunction `json:"function"`
}

type chatCallState struct {
	id        string
	name      strings.Builder
	arguments strings.Builder
}

func (c *chatCallState) value() ToolCall {
	return ToolCall{
		ID:        c.id,
		Name:      c.name.String(),
		Arguments: json.RawMessage(c.arguments.String()),
	}
}

type chatStream struct {
	provider         string
	auth             ChatAuth
	model            string
	stream           Stream
	text             strings.Builder
	reasoning        strings.Builder
	reasoningContent strings.Builder
	calls            map[int]*chatCallState
	usage            Usage
	finish           string
	done             bool
	observed         bool
	start, first     time.Time
	bytes            int
	events           int
	thinkingSent     bool
}

func (s *chatStream) consume(data []byte) (bool, error) {
	s.bytes += len(data)
	s.events++
	if s.bytes > 64<<20 || s.events > 100000 {
		return false, errors.New("chat stream exceeds limit")
	}
	if string(data) == "[DONE]" {
		if err := s.validateFinish(); err != nil {
			return false, err
		}
		s.done = true
		return true, nil
	}
	var chunk chatChunk
	if err := json.Unmarshal(data, &chunk); err != nil {
		return false, fmt.Errorf("decode chat chunk: %w", err)
	}
	if chunk.Error != nil {
		return false, &apiError{
			provider: s.provider,
			code:     string(chunk.Error.Code),
			message:  chunk.Error.Message,
			hint:     s.auth.hintFromCode(string(chunk.Error.Code), chunk.Error.Message),
		}
	}
	if chunk.Usage != nil {
		if err := s.recordUsage(chunk); err != nil {
			return false, err
		}
	}
	return false, s.consumeChoice(chunk)
}

func (s *chatStream) recordUsage(chunk chatChunk) error {
	for _, count := range []int64{chunk.Usage.Input, chunk.Usage.Output, chunk.Usage.InputDetails.Cached, chunk.Usage.OutputDetails.Reasoning} {
		if count < 0 {
			return errors.New("chat provider reported a negative token count")
		}
	}
	if chunk.Usage.Cost < 0 || math.IsNaN(chunk.Usage.Cost) || math.IsInf(chunk.Usage.Cost, 0) {
		return errors.New("chat provider reported an invalid cost")
	}
	s.usage = Usage{
		InputTokens:       chunk.Usage.Input,
		OutputTokens:      chunk.Usage.Output,
		CachedInputTokens: chunk.Usage.InputDetails.Cached,
		ReasoningTokens:   chunk.Usage.OutputDetails.Reasoning,
		CostUSD:           chunk.Usage.Cost,
	}
	return nil
}

func (s *chatStream) consumeChoice(chunk chatChunk) error {
	if len(chunk.Choices) == 0 {
		if chunk.Choices != nil && chunk.Usage != nil && s.finish != "" {
			return nil
		}
		return errors.New("chat chunk has no completion choice")
	}
	if len(chunk.Choices) != 1 {
		return errors.New("chat provider returned multiple completion choices")
	}
	choice := chunk.Choices[0]
	if choice.Index == nil || *choice.Index != 0 || choice.Delta == nil {
		return errors.New("invalid chat choice index or delta")
	}
	if s.finish != "" {
		return s.afterFinish(choice)
	}
	if err := s.consumeDelta(*choice.Delta); err != nil {
		return err
	}
	if choice.Finish != nil {
		s.finish = *choice.Finish
	}
	return nil
}

func (s *chatStream) afterFinish(choice chatChoice) error {
	delta := choice.Delta
	if err := validateChatDelta(*delta); err != nil {
		return err
	}
	if choice.Finish != nil && *choice.Finish != s.finish {
		return errors.New("chat provider changed its finish reason")
	}
	if delta.Content != "" || delta.Refusal != "" || delta.Reasoning != "" ||
		delta.ReasoningContent != "" || len(delta.Calls) > 0 {
		return errors.New("chat provider sent output after its finish reason")
	}
	return nil
}

func (s *chatStream) consumeDelta(delta chatDelta) error {
	if err := validateChatDelta(delta); err != nil {
		return err
	}
	s.observe(delta)
	if err := s.recordReasoning(delta); err != nil {
		return err
	}
	for _, call := range delta.Calls {
		if err := s.recordCall(call); err != nil {
			return err
		}
	}
	text := delta.Content + delta.Refusal
	s.text.WriteString(text)
	if text == "" {
		return nil
	}
	s.stream.Text(text)
	return nil
}

// observe includes invisible output: retrying reasoning or tool fragments
// can repeat provider work even before any text reaches the user.
func (s *chatStream) observe(delta chatDelta) {
	if delta.Content == "" && delta.Refusal == "" && delta.Reasoning == "" &&
		delta.ReasoningContent == "" && len(delta.Calls) == 0 {
		return
	}
	if !s.observed {
		s.first = time.Now()
	}
	s.observed = true
}

func (s *chatStream) recordReasoning(delta chatDelta) error {
	s.reasoning.WriteString(delta.Reasoning)
	s.reasoningContent.WriteString(delta.ReasoningContent)
	if s.reasoning.Len()+s.reasoningContent.Len() > 4<<20 {
		return errors.New("chat reasoning exceeds byte limit")
	}
	if !s.thinkingSent && (delta.Reasoning != "" || delta.ReasoningContent != "") {
		s.thinkingSent = true
		s.stream.Thinking()
	}
	return nil
}

func validateChatDelta(delta chatDelta) error {
	if delta.Role != "" && delta.Role != "assistant" {
		return errors.New("chat completion delta has an invalid role")
	}
	if delta.LegacyCall != nil || delta.Audio != nil {
		return errors.New("chat provider returned an unsupported legacy call or audio delta")
	}
	return nil
}

func (s *chatStream) recordCall(delta chatCallDelta) error {
	if delta.Index == nil || *delta.Index < 0 || *delta.Index >= 128 ||
		(delta.Type != "" && delta.Type != "function") {
		return errors.New("invalid chat tool index or type")
	}
	call := s.calls[*delta.Index]
	if call == nil {
		call = new(chatCallState)
	}
	if delta.ID != "" {
		if call.id != "" && call.id != delta.ID {
			return errors.New("chat tool call changed identity")
		}
		call.id = delta.ID
	}
	if len(call.id) > 1024 || call.name.Len()+len(delta.Function.Name) > 1024 ||
		call.arguments.Len()+len(delta.Function.Arguments) > 4<<20 {
		return errors.New("chat tool call exceeds byte limit")
	}
	call.name.WriteString(delta.Function.Name)
	call.arguments.WriteString(delta.Function.Arguments)
	s.calls[*delta.Index] = call
	return nil
}

func (s *chatStream) validateFinish() error {
	switch s.finish {
	case "stop":
		if len(s.calls) != 0 {
			return errors.New("chat completion stopped with unfinished tool calls")
		}
	case "tool_calls":
		if len(s.calls) == 0 {
			return errors.New("chat completion finished without its tool calls")
		}
	default:
		return fmt.Errorf("chat completion has no usable finish reason (%q)", s.finish)
	}
	seen := make(map[string]bool)
	for _, call := range s.calls {
		if err := validateChatCall(call.value(), seen); err != nil {
			return err
		}
	}
	return nil
}

func validateChatCall(call ToolCall, seen map[string]bool) error {
	if call.ID == "" || seen[call.ID] || call.Name == "" {
		return errors.New("chat tool calls require unique IDs and nonempty names")
	}
	arguments := strings.TrimSpace(string(call.Arguments))
	if !json.Valid([]byte(arguments)) || !strings.HasPrefix(arguments, "{") {
		return errors.New("chat tool arguments must be a JSON object")
	}
	seen[call.ID] = true
	return nil
}

func (s *chatStream) response() Response {
	completion := Response{Message: Message{Role: Assistant, Text: s.text.String()}, Usage: s.usage}
	if !s.first.IsZero() {
		completion.Stats.FirstOutput = s.first.Sub(s.start)
	}
	if !s.done {
		return completion
	}
	for _, index := range slices.Sorted(maps.Keys(s.calls)) {
		completion.Message.ToolCalls = append(completion.Message.ToolCalls, s.calls[index].value())
	}
	if s.reasoning.Len()+s.reasoningContent.Len() > 0 {
		data, _ := json.Marshal(
			chatReasoning{Reasoning: s.reasoning.String(), Content: s.reasoningContent.String()},
		) // strings cannot fail to marshal.
		completion.Message.Replay = &Replay{
			Provider: s.provider,
			Model:    s.model,
			Items:    []json.RawMessage{data},
		}
	}
	return completion
}
