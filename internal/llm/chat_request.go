package llm

import (
	"encoding/json"
	"fmt"
	"slices"
)

type chatRequest struct {
	Model         string        `json:"model"`
	Messages      []chatMessage `json:"messages"`
	Tools         []chatTool    `json:"tools,omitzero"`
	Stream        bool          `json:"stream"`
	StreamOptions struct {
		IncludeUsage bool `json:"include_usage"`
	} `json:"stream_options"`
}

type chatMessage struct {
	Role             string     `json:"role"`
	Content          any        `json:"content"`
	ToolCalls        []chatCall `json:"tool_calls,omitzero"`
	ToolCallID       string     `json:"tool_call_id,omitzero"`
	Reasoning        string     `json:"reasoning,omitzero"`
	ReasoningContent string     `json:"reasoning_content,omitzero"`
}

type chatCall struct {
	ID       string       `json:"id"`
	Type     string       `json:"type"`
	Function chatFunction `json:"function"`
}
type chatFunction struct {
	Name      string `json:"name"`
	Arguments string `json:"arguments"`
}
type chatTool struct {
	Type     string           `json:"type"`
	Function chatToolFunction `json:"function"`
}
type chatToolFunction struct {
	Name        string          `json:"name"`
	Description string          `json:"description"`
	Parameters  json.RawMessage `json:"parameters"`
}
type chatPart struct {
	Type     string     `json:"type"`
	Text     string     `json:"text,omitzero"`
	ImageURL *chatImage `json:"image_url,omitzero"`
}
type chatImage struct {
	URL string `json:"url"`
}

func (c *Chat) body(request Request) ([]byte, error) {
	body := chatRequest{
		Model:    c.model,
		Messages: make([]chatMessage, 0, len(request.Messages)+1),
		Tools:    slices.Grow([]chatTool(nil), len(request.Tools)),
		Stream:   true,
	}
	body.StreamOptions.IncludeUsage = true
	if request.Instructions != "" {
		body.Messages = append(
			body.Messages,
			chatMessage{Role: "system", Content: request.Instructions},
		)
	}
	images := &imageBudget{blob: request.Blob, skip: countImages(request.Messages) - maxImages}
	for message := range providerMessages(request.Messages) {
		projected, err := c.message(message, images)
		if err != nil {
			return nil, err
		}
		body.Messages = append(body.Messages, projected)
	}
	for _, spec := range request.Tools {
		body.Tools = append(
			body.Tools,
			chatTool{
				Type:     "function",
				Function: chatToolFunction(spec),
			},
		)
	}
	return json.Marshal(body)
}

func (c *Chat) message(message Message, images *imageBudget) (chatMessage, error) {
	projected := chatMessage{
		Role:       message.Role,
		Content:    c.content(message, images),
		ToolCallID: message.ToolCallID,
		ToolCalls:  slices.Grow([]chatCall(nil), len(message.ToolCalls)),
	}
	for _, call := range message.ToolCalls {
		projected.ToolCalls = append(
			projected.ToolCalls,
			chatCall{
				ID:       call.ID,
				Type:     "function",
				Function: chatFunction{Name: call.Name, Arguments: string(call.Arguments)},
			},
		)
	}
	if message.Text == "" && len(message.Attachments) == 0 && len(message.ToolCalls) > 0 {
		projected.Content = nil
	}
	for _, item := range c.replay(message) {
		var reasoning chatReasoning
		if err := json.Unmarshal(item, &reasoning); err != nil {
			return projected, fmt.Errorf("decode chat reasoning replay: %w", err)
		}
		projected.Reasoning += reasoning.Reasoning
		projected.ReasoningContent += reasoning.Content
	}
	return projected, nil
}

func (c *Chat) replay(message Message) []json.RawMessage {
	replay := message.Replay
	if message.Role != Assistant || replay == nil || replay.Provider != c.name ||
		replay.Model != c.model {
		return nil
	}
	return replay.Items
}

// ReplaySize estimates the replay bytes sent with message for compaction.
// Encoded JSON is a conservative approximation of the reasoning text.
func (c *Chat) ReplaySize(message Message) int {
	size := 0
	for _, item := range c.replay(message) {
		size += len(item)
	}
	return size
}

func (c *Chat) content(message Message, images *imageBudget) any {
	if len(message.Attachments) == 0 {
		return message.Text
	}
	parts := make([]chatPart, 0, len(message.Attachments)+1)
	if message.Text != "" {
		parts = append(parts, chatPart{Type: "text", Text: message.Text})
	}
	for _, a := range message.Attachments {
		if c.vision != nil && !*c.vision {
			parts = append(
				parts,
				chatPart{
					Type: "text",
					Text: fmt.Sprintf(
						"[model %q does not support image input; image %q retained in session]",
						c.model,
						a.Name,
					),
				},
			)
			continue
		}
		part := images.part(a)
		if part.ImageURL != "" {
			parts = append(
				parts,
				chatPart{Type: "image_url", ImageURL: &chatImage{URL: part.ImageURL}},
			)
		} else {
			parts = append(parts, chatPart{Type: "text", Text: part.Text})
		}
	}
	return parts
}
