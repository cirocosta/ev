// Package message defines provider-neutral conversation values.
package message

import (
	"encoding/json"
	"time"
)

// Roles of a conversation message.
const (
	User      = "user"
	Assistant = "assistant"
	Tool      = "tool"
)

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
	Provider string            `json:"provider,omitzero"`
	Model    string            `json:"model"`
	Items    []json.RawMessage `json:"items"`
}

// Usage counts the tokens of one response, or of several added up.
type Usage struct {
	InputTokens  int64 `json:"input_tokens"`
	OutputTokens int64 `json:"output_tokens"`
	// CachedInputTokens of InputTokens came from the provider's cache.
	CachedInputTokens int64 `json:"cached_input_tokens,omitzero"`
	// ReasoningTokens of OutputTokens were hidden reasoning.
	ReasoningTokens int64 `json:"reasoning_tokens,omitzero"`
	// CostUSD is what the provider charged, when it says.
	CostUSD float64 `json:"cost_usd,omitzero"`
}

// Add adds the counts of other to u.
func (u *Usage) Add(other Usage) {
	u.InputTokens += other.InputTokens
	u.OutputTokens += other.OutputTokens
	u.CachedInputTokens += other.CachedInputTokens
	u.ReasoningTokens += other.ReasoningTokens
	u.CostUSD += other.CostUSD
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

// ToolSpec describes a tool supplied to the model.
type ToolSpec struct {
	Name        string          `json:"name"`
	Description string          `json:"description"`
	Parameters  json.RawMessage `json:"parameters"`
}
