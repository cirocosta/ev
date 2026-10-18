// Package llm defines the provider-neutral conversation model and the
// streaming interface that model providers implement.
package llm

import (
	"context"
	"encoding/json"
	"errors"
)

// Roles of a conversation message.
const (
	User      = "user"
	Assistant = "assistant"
	Tool      = "tool"
)

// ErrContextLimit reports a request that exceeded the model's context window.
var ErrContextLimit = errors.New("context limit exceeded")

// Message is one conversation entry. An assistant message may carry tool
// calls; a tool message answers exactly one of them by ToolCallID.
type Message struct {
	Role       string     `json:"role"`
	Text       string     `json:"text,omitzero"`
	ToolCalls  []ToolCall `json:"tool_calls,omitzero"`
	ToolCallID string     `json:"tool_call_id,omitzero"`
	// Replay holds opaque provider items, such as encrypted reasoning, that
	// are sent back verbatim with this message to the same model.
	Replay *Replay `json:"replay,omitzero"`
}

// ToolCall is a model request to run a tool. Arguments is a JSON object.
type ToolCall struct {
	ID        string          `json:"id"`
	Name      string          `json:"name"`
	Arguments json.RawMessage `json:"arguments"`
}

// Replay is provider state tied to the model that produced it.
type Replay struct {
	Model string            `json:"model"`
	Items []json.RawMessage `json:"items"`
}

// ToolSpec describes a tool to the model. Parameters is a JSON schema.
type ToolSpec struct {
	Name        string          `json:"name"`
	Description string          `json:"description"`
	Parameters  json.RawMessage `json:"parameters"`
}

// Request is one model call.
type Request struct {
	// Session identifies the conversation to the provider, for caching.
	Session      string
	Instructions string
	Messages     []Message
	Tools        []ToolSpec
}

// Usage counts the tokens of one response.
type Usage struct {
	InputTokens  int64 `json:"input_tokens"`
	OutputTokens int64 `json:"output_tokens"`
}

// Response is the complete result of one model call.
type Response struct {
	Message Message
	Usage   Usage
}

// Stream receives live progress of a response. Implementations must be
// cheap; they run on the provider's goroutine.
type Stream interface {
	// Text receives assistant text as it arrives.
	Text(delta string)
	// Thinking reports that the model is reasoning.
	Thinking()
}

// Provider runs model calls.
type Provider interface {
	// Model returns the model identifier, for example "gpt-6.1-sol".
	Model() string
	Complete(ctx context.Context, request Request, stream Stream) (Response, error)
}
