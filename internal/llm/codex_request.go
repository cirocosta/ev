package llm

import (
	"cmp"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
)

// codexOutputReplay replaces generic text and calls. A distinct wire identity
// makes older servers ignore it and fall back to the generic message safely.
const codexOutputReplay = "codex-output"

type responseRequest struct {
	Model             string             `json:"model"`
	PromptCacheKey    string             `json:"prompt_cache_key,omitzero"`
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

// request items carry only their own wire fields, rather than allocating
// the larger output-decoding union for every message and tool result.
type responseMessage struct {
	Type    string         `json:"type"`
	Role    string         `json:"role"`
	Phase   string         `json:"phase,omitzero"`
	Content []responsePart `json:"content"`
}

type responseCall struct {
	Type      string `json:"type"`
	CallID    string `json:"call_id"`
	Name      string `json:"name"`
	Arguments string `json:"arguments"`
}

type responseCallOutput struct {
	Type   string `json:"type"`
	CallID string `json:"call_id"`
	Output string `json:"output"`
}

// responseItem is an input or output item of the Responses API.
type responseItem struct {
	Type      string         `json:"type"`
	Role      string         `json:"role,omitzero"`
	Phase     string         `json:"phase,omitzero"`
	CallID    string         `json:"call_id,omitzero"`
	Name      string         `json:"name,omitzero"`
	Arguments string         `json:"arguments,omitzero"`
	Output    *string        `json:"output,omitzero"`
	Content   []responsePart `json:"content,omitzero"`
	// replay is a completed output item, sent back in its original order.
	replay json.RawMessage
	// streamed collects a call's argument deltas until they arrive whole.
	streamed []byte
}

type responsePart struct {
	Type    string `json:"type"`
	Text    string `json:"text,omitzero"`
	Refusal string `json:"refusal,omitzero"`
	// ImageURL is a data URL of an input_image part.
	ImageURL string `json:"image_url,omitzero"`
}

func (c *Codex) body(request Request) ([]byte, error) {
	return json.Marshal(c.structuredBody(request))
}

func (c *Codex) structuredBody(request Request) responseRequest {
	body := responseRequest{
		Model:             c.model,
		PromptCacheKey:    cmp.Or(request.CacheKey, request.Session),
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
	images := &imageBudget{blob: request.Blob, skip: countImages(request.Messages) - maxImages}
	for message := range providerMessages(request.Messages) {
		body.Input = c.appendInput(body.Input, message, images)
	}
	for _, tool := range request.Tools {
		body.Tools = append(body.Tools, responseTool{
			Type:        "function",
			Name:        tool.Name,
			Description: tool.Description,
			Parameters:  tool.Parameters,
		})
	}
	return body
}

// appendInput writes directly into the request's input slice. Historical
// messages need no temporary slice; full replay keeps the provider's order.
func (c *Codex) appendInput(items []any, message Message, images *imageBudget) []any {
	if replay := c.replay(message); replay != nil {
		for _, item := range replay.Items {
			items = append(items, item)
		}
		if replay.Provider == codexOutputReplay && message.Role == Assistant {
			return items
		}
	}
	if message.Role == Tool {
		return append(items, responseCallOutput{
			Type:   "function_call_output",
			CallID: message.ToolCallID,
			Output: message.Text,
		})
	}
	if content := messageContent(message, images); len(content) > 0 {
		items = append(items, responseMessage{
			Type:    "message",
			Role:    message.Role,
			Phase:   message.Phase,
			Content: content,
		})
	}
	for _, call := range message.ToolCalls {
		items = append(items, responseCall{
			Type:      "function_call",
			CallID:    call.ID,
			Name:      call.Name,
			Arguments: string(call.Arguments),
		})
	}
	return items
}

func (c *Codex) replay(message Message) *Replay {
	replay := message.Replay
	if replay == nil || replay.Model != c.model ||
		(replay.Provider != "" && replay.Provider != "codex" && replay.Provider != codexOutputReplay) {
		return nil
	}
	return replay
}

// messageContent is the text of a message, then its images.
func messageContent(message Message, images *imageBudget) []responsePart {
	var content []responsePart
	if message.Text != "" {
		kind := "input_text"
		if message.Role == Assistant {
			kind = "output_text"
		}
		content = append(content, responsePart{Type: kind, Text: message.Text})
	}
	for _, a := range message.Attachments {
		content = append(content, images.part(a))
	}
	return content
}

// maxImages bounds the images of one request: the latest go as images,
// older ones as notes, so that a long session's requests stay small.
const maxImages = 8

// imageBudget turns the attachments of a request into parts, the first
// skip of them as notes.
type imageBudget struct {
	blob func(string) ([]byte, error)
	skip int
}

func countImages(messages []Message) int {
	n := 0
	for _, m := range messages {
		n += len(m.Attachments)
	}
	return n
}

// part sends an attachment as an image the model sees. An older image,
// or one whose bytes cannot be read, becomes a note, so that one lost
// file does not stop the session.
func (b *imageBudget) part(a Attachment) responsePart {
	if b.skip > 0 {
		b.skip--
		return responsePart{
			Type: "input_text",
			Text: fmt.Sprintf("[image %q was shown earlier and is left out now]", a.Name),
		}
	}
	err := errors.New("no blob store")
	if b.blob != nil {
		var data []byte
		if data, err = b.blob(a.Ref); err == nil {
			return responsePart{
				Type:     "input_image",
				ImageURL: "data:" + a.Mime + ";base64," + base64.StdEncoding.EncodeToString(data),
			}
		}
	}
	return responsePart{
		Type: "input_text",
		Text: fmt.Sprintf("[image %q is no longer available: %v]", a.Name, err),
	}
}
