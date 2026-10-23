package event

import (
	"errors"

	"github.com/cirocosta/ev/internal/llm"
)

// TypeModelContext records the public provenance of a native request.
const TypeModelContext = "model.context"

// ContextMessage references public content in the actual provider-bound request.
// Opaque reasoning and replay are represented by metadata only.
type ContextMessage struct {
	Seq         uint64   `json:"seq,omitzero"`
	Role        string   `json:"role"`
	Origin      string   `json:"origin"`
	Digest      string   `json:"digest"`
	Bytes       int      `json:"bytes"`
	Attachments []string `json:"attachments,omitzero"`
	Memory      []string `json:"memory,omitzero"`
	Text        *string  `json:"text,omitzero"`
	Truncated   bool     `json:"truncated,omitzero"`
}

// ModelContext is a bounded manifest captured immediately before a native request.
// Nil instruction/tool snapshots reuse the previous manifest with matching hashes.
type ModelContext struct {
	Turn              string  `json:"turn"`
	Provider          string  `json:"provider"`
	Model             string  `json:"model"`
	Through           uint64  `json:"through"`
	Digest            string  `json:"digest"`
	InstructionDigest string  `json:"instruction_digest"`
	Instructions      *string `json:"instructions,omitzero"`
	// InstructionLabels are captured prompt headers, not filesystem attestations.
	InstructionLabels []string         `json:"instruction_labels,omitzero"`
	ToolsDigest       string           `json:"tools_digest"`
	Tools             *[]llm.ToolSpec  `json:"tools,omitzero"`
	Messages          []ContextMessage `json:"messages"`
	MessageCount      int              `json:"message_count"`
	Omitted           int              `json:"omitted"`
	Compacted         int              `json:"compacted"`
	Replay            bool             `json:"replay"`
}

func (s *State) applyModelContext(e Event) error {
	c := e.ModelContext
	if c == nil || s.Turn == "" || c.Turn != s.Turn || c.Through >= e.Seq ||
		len(c.Digest) != 64 || len(c.InstructionDigest) != 64 || len(c.ToolsDigest) != 64 ||
		len(c.Messages) > 100 || c.Omitted < 0 || c.MessageCount != len(c.Messages)+c.Omitted {
		return errors.New("invalid native request context manifest")
	}
	next := *c
	if previous := s.ModelContext; previous != nil {
		if next.Instructions == nil && next.InstructionDigest == previous.InstructionDigest {
			next.Instructions = previous.Instructions
		}
		if next.Tools == nil && next.ToolsDigest == previous.ToolsDigest {
			next.Tools = previous.Tools
		}
	}
	s.ModelContext = &next
	return nil
}
