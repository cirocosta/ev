// Package llm defines the provider-neutral conversation model and the
// streaming interface that model providers implement.
package llm

import (
	"context"
	"encoding/json"
	"errors"
	"time"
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
	Role string `json:"role"`
	// Phase distinguishes progress from a terminal answer when the provider
	// reports it. Empty retains the behavior of models without phases.
	Phase      string     `json:"phase,omitzero"`
	Text       string     `json:"text,omitzero"`
	ToolCalls  []ToolCall `json:"tool_calls,omitzero"`
	ToolCallID string     `json:"tool_call_id,omitzero"`
	// Replay holds opaque provider items, such as encrypted reasoning, that
	// are sent back verbatim with this message to the same model.
	Replay *Replay `json:"replay,omitzero"`
	// Attachments are images from a user or tool message. The message names them;
	// their bytes stay in the session's blob store.
	Attachments []Attachment `json:"attachments,omitzero"`
}

// Attachment is a user-provided image or tool screenshot, named by Ref,
// the hex SHA-256 of its bytes. Name is the user or tool supplied name;
// the remaining fields describe the stored bytes.
type Attachment struct {
	Ref    string `json:"ref"`
	Name   string `json:"name"`
	Mime   string `json:"mime"`
	Size   int64  `json:"size"`
	Width  int    `json:"width"`
	Height int    `json:"height"`
}

// ToolCall is a model request to run a tool. Arguments is a JSON object.
type ToolCall struct {
	ID        string          `json:"id"`
	Name      string          `json:"name"`
	Arguments json.RawMessage `json:"arguments"`
}

// Replay is provider state tied to the model that produced it.
type Replay struct {
	// Provider scopes replay to its wire format. Empty identifies historical
	// Codex replay, so old logs remain usable without rewriting events.
	Provider string `json:"provider,omitzero"`
	Model    string `json:"model"`
	// Full replaces the generic assistant text and calls with ordered output.
	// Older logs contain only supplemental reasoning or checkpoints.
	Full  bool              `json:"full,omitzero"`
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
type Usage struct {
	InputTokens  int64 `json:"input_tokens"`
	OutputTokens int64 `json:"output_tokens"`
	// CachedInputTokens of InputTokens came from the provider's cache.
	CachedInputTokens int64 `json:"cached_input_tokens,omitzero"`
	// ReasoningTokens of OutputTokens were hidden reasoning.
	ReasoningTokens int64 `json:"reasoning_tokens,omitzero"`
}

// Add adds the counts of other to u.
func (u *Usage) Add(other Usage) {
	u.InputTokens += other.InputTokens
	u.OutputTokens += other.OutputTokens
	u.CachedInputTokens += other.CachedInputTokens
	u.ReasoningTokens += other.ReasoningTokens
}

// Response is the complete result of one model call.
type Response struct {
	Message Message
	Usage   Usage
	Stats   Stats
}

// Stats describe how a model call went, for clients to show.
type Stats struct {
	// FirstOutput is the time from the start of the call to its first
	// streamed output, zero when none arrived.
	FirstOutput time.Duration
	// Retries counts the requests after the first one.
	Retries int
	// RetryWait is the time spent waiting between requests.
	RetryWait time.Duration
}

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
