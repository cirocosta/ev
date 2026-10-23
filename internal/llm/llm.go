// Package llm defines model provider interfaces and implementations.
package llm

import (
	"context"
	"encoding/json"
	"errors"

	"github.com/cirocosta/ev/sdk/go/message"
)

// Roles of a conversation message.
const (
	User      = message.User
	Assistant = message.Assistant
	Tool      = message.Tool
)

// ErrContextLimit reports a request that exceeded the model's context window.
var ErrContextLimit = errors.New("context limit exceeded")

// Message is one conversation entry. An assistant message may carry tool
// calls; a tool message answers exactly one of them by ToolCallID.
type Message = message.Message

// Attachment is a user-provided image or tool screenshot, named by Ref,
// the hex SHA-256 of its bytes. Name is the user or tool supplied name;
// the remaining fields describe the stored bytes.
type Attachment = message.Attachment

// ToolCall is a model request to run a tool. Arguments is a JSON object.
type ToolCall = message.ToolCall

// Replay is provider state tied to the model that produced it.
type Replay = message.Replay

// ToolSpec describes a tool to the model. Parameters is a JSON schema.
type ToolSpec struct {
	Name        string          `json:"name"`
	Description string          `json:"description"`
	Parameters  json.RawMessage `json:"parameters"`
}

// Request is one model call.
type Request struct {
	// SingleAttempt disables provider retries for caller-owned retry budgets.
	SingleAttempt bool
	// Session identifies the conversation to the provider, for caching.
	Session string
	// CacheKey keeps prefix routing stable across forks; empty uses Session.
	CacheKey     string
	Instructions string
	Messages     []Message
	Tools        []ToolSpec
	// Blob returns the bytes of an attachment by its ref; nil when the
	// conversation has none.
	Blob func(ref string) ([]byte, error)
}

// Usage counts the tokens of one response, or of several added up.
type Usage = message.Usage

// Response is the complete result of one model call.
type Response = message.Response

// Stats describe how a model call went, for clients to show.
type Stats = message.Stats

// Stream receives live progress of a response. Implementations must be
// cheap; they run on the provider's goroutine.
type Stream interface {
	// Text receives assistant text as it arrives.
	Text(delta string)
	// Thinking reports that the model is reasoning.
	Thinking()
}

// Compactor optionally produces an opaque provider-native context checkpoint.
type Compactor interface {
	Compact(context.Context, Request) (Response, error)
}

// Provider runs model calls.
type Provider interface {
	// Model returns the model identifier, for example "gpt-6.1-sol".
	Model() string
	Complete(ctx context.Context, request Request, stream Stream) (Response, error)
}
