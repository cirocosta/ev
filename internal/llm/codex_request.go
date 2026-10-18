package llm

import (
	"encoding/json"
)

type responseRequest struct {
	Model             string             `json:"model"`
	Instructions      string             `json:"instructions"`
	Input             []any              `json:"input"`
	Tools             []responseTool     `json:"tools"`
	Store             bool               `json:"store"`
	Stream            bool               `json:"stream"`
	ParallelToolCalls bool               `json:"parallel_tool_calls"`
	Include           []string           `json:"include"`
	Reasoning         *responseReasoning `json:"reasoning,omitzero"`
}

type responseTool struct {
	Type        string          `json:"type"`
	Name        string          `json:"name"`
	Description string          `json:"description"`
	Parameters  json.RawMessage `json:"parameters"`
	Strict      bool            `json:"strict"`
}

type responseReasoning struct {
	Effort  string `json:"effort"`
	Summary string `json:"summary"`
}

// responseItem is an input or output item of the Responses API.
type responseItem struct {
	Type      string         `json:"type"`
	Role      string         `json:"role,omitzero"`
	CallID    string         `json:"call_id,omitzero"`
	Name      string         `json:"name,omitzero"`
	Arguments string         `json:"arguments,omitzero"`
	Output    *string        `json:"output,omitzero"`
	Content   []responsePart `json:"content,omitzero"`
	// replay is the raw item of finished reasoning, sent back next turn.
	replay json.RawMessage
}

type responsePart struct {
	Type    string `json:"type"`
	Text    string `json:"text,omitzero"`
	Refusal string `json:"refusal,omitzero"`
}

func (c *Codex) body(request Request) ([]byte, error) {
	body := responseRequest{
		Model:             c.model,
		Instructions:      request.Instructions,
		Input:             make([]any, 0, len(request.Messages)),
		Tools:             make([]responseTool, 0, len(request.Tools)),
		Stream:            true,
		ParallelToolCalls: true,
		Include:           []string{"reasoning.encrypted_content"},
	}
	if body.Instructions == "" {
		body.Instructions = "You are a helpful coding assistant."
	}
	if c.effort != "" && c.effort != "auto" {
		body.Reasoning = &responseReasoning{Effort: c.effort, Summary: "auto"}
	}
	for _, message := range request.Messages {
		body.Input = append(body.Input, c.inputItems(message)...)
	}
	for _, tool := range request.Tools {
		body.Tools = append(body.Tools, responseTool{
			Type:        "function",
			Name:        tool.Name,
			Description: tool.Description,
			Parameters:  tool.Parameters,
		})
	}
	return json.Marshal(body)
}

// inputItems maps one message to replay items, then text, then tool calls.
// replay is sent only to the model that produced it.
func (c *Codex) inputItems(message Message) []any {
	var items []any
	if message.Replay != nil && message.Replay.Model == c.model {
		for _, item := range message.Replay.Items {
			items = append(items, item)
		}
	}
	if message.Role == Tool {
		output := message.Text
		return append(items, responseItem{
			Type:   "function_call_output",
			CallID: message.ToolCallID,
			Output: &output,
		})
	}
	if message.Text != "" {
		kind := "input_text"
		if message.Role == Assistant {
			kind = "output_text"
		}
		items = append(items, responseItem{
			Type:    "message",
			Role:    message.Role,
			Content: []responsePart{{Type: kind, Text: message.Text}},
		})
	}
	for _, call := range message.ToolCalls {
		items = append(items, responseItem{
			Type:      "function_call",
			CallID:    call.ID,
			Name:      call.Name,
			Arguments: string(call.Arguments),
		})
	}
	return items
}
