package llm

import (
	"bytes"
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
		full := replay.Provider == codexOutputReplay && message.Role == Assistant
		items = appendReplay(items, replay, message.ToolCalls, full)
		if full {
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

var (
	argumentsName = []byte(`"arguments":`)
	// callPrefix leads every function call item: Codex sends the type first,
	// and recorded calls keep it there.
	callPrefix = []byte(`{"type":"function_call"`)
)

// isCall matches a function call item by its leading type, never scanning
// the rest of an item, such as reasoning ciphertext.
func isCall(item json.RawMessage) bool {
	return bytes.HasPrefix(item, callPrefix) && len(item) > len(callPrefix) &&
		(item[len(callPrefix)] == ',' || item[len(callPrefix)] == '}')
}

// withArguments restores the arguments a recorded call item left to the
// message's tool call of the same id, expected n-th; items that kept them
// stay as they are. It runs for every past call of every request, so it
// quotes by hand rather than through a JSON encoder.
func withArguments(item json.RawMessage, calls []ToolCall, n int) json.RawMessage {
	if bytes.Contains(item, argumentsName) {
		return item
	}
	call, ok := callOf(item, calls, n)
	end := bytes.LastIndexByte(item, '}')
	if !ok || end < 0 {
		return item
	}
	out := make(json.RawMessage, 0, len(item)+len(argumentsName)+len(call.Arguments)+8)
	out = append(out, item[:end]...)
	out = append(out, ',')
	out = append(out, argumentsName...)
	out = appendQuoted(out, call.Arguments)
	return append(out, item[end:]...)
}

func callOf(item json.RawMessage, calls []ToolCall, n int) (ToolCall, bool) {
	has := func(call ToolCall) bool {
		var key [96]byte
		quoted := appendQuoted(append(key[:0], `"call_id":`...), []byte(call.ID))
		return bytes.Contains(item, quoted)
	}
	if n < len(calls) && has(calls[n]) {
		return calls[n], true
	}
	for _, call := range calls {
		if has(call) {
			return call, true
		}
	}
	return ToolCall{}, false
}

// appendQuoted appends text as a JSON string, as encoding/json writes it
// without HTML escaping: quotes, backslashes and control bytes escaped.
func appendQuoted(out, text []byte) []byte {
	const hex = "0123456789abcdef"
	out = append(out, '"')
	start := 0
	for i, c := range text {
		if c >= 0x20 && c != '"' && c != '\\' {
			continue
		}
		out = append(out, text[start:i]...)
		switch c {
		case '"', '\\':
			out = append(out, '\\', c)
		case '\n':
			out = append(out, '\\', 'n')
		case '\r':
			out = append(out, '\\', 'r')
		case '\t':
			out = append(out, '\\', 't')
		default:
			out = append(out, '\\', 'u', '0', '0', hex[c>>4], hex[c&0xf])
		}
		start = i + 1
	}
	out = append(out, text[start:]...)
	return append(out, '"')
}

// appendReplay writes a message's recorded items; a complete output's calls
// get back the arguments they left to the message.
func appendReplay(items []any, replay *Replay, calls []ToolCall, full bool) []any {
	n := 0
	for _, item := range replay.Items {
		if full && isCall(item) {
			item = withArguments(item, calls, n)
			n++
		}
		items = append(items, item)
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
				ImageURL: imageDataURL(a.Mime, data),
			}
		}
	}
	return responsePart{
		Type: "input_text",
		Text: fmt.Sprintf("[image %q is no longer available: %v]", a.Name, err),
	}
}

func imageDataURL(mime string, data []byte) string {
	if len(data) == 0 {
		return "data:" + mime + ";base64,"
	}
	prefix := len("data:") + len(mime) + len(";base64,")
	url := make([]byte, prefix+base64.StdEncoding.EncodedLen(len(data)))
	n := copy(url, "data:")
	n += copy(url[n:], mime)
	copy(url[n:], ";base64,")
	base64.StdEncoding.Encode(url[prefix:], data)
	return string(url)
}
