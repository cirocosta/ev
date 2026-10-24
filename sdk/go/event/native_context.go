package event

// ContextMessage references public content in a prepared native request.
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

// NativeContext describes the request boundary of one canonical prompt capture.
// Definitions belong to Prompt; this metadata never duplicates their bodies.
type NativeContext struct {
	Provider          string `json:"provider"`
	Model             string `json:"model"`
	Through           uint64 `json:"through"`
	Digest            string `json:"digest"`
	InstructionDigest string `json:"instruction_digest"`
	ToolsDigest       string `json:"tools_digest"`
	// InstructionLabels are prompt text headers, not filesystem attestations.
	InstructionLabels []string         `json:"instruction_labels,omitzero"`
	Messages          []ContextMessage `json:"messages"`
	MessageCount      int              `json:"message_count"`
	Omitted           int              `json:"omitted"`
	Compacted         int              `json:"compacted"`
	Replay            bool             `json:"replay"`
}
