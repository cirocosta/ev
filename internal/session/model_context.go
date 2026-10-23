package session

import (
	"encoding/json"
	"errors"
	"strings"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

func jsonDigest(v any) string {
	data, _ := json.Marshal(v)
	return event.Digest(data)
}

func publicMessage(m llm.Message) llm.Message { m.Replay = nil; return m }

// captureContext sees the exact native request, never a reconstructed estimate.
// Unchanged snapshots reuse the fold; message bodies stay in their source events.
func (t *turn) captureContext(request llm.Request) error {
	s := t.s
	s.mu.Lock()
	defer s.mu.Unlock()
	if t.id == "" || t.id != s.state.Turn {
		return errors.New("context belongs to an ended turn")
	}
	settings := s.state.Session.Settings
	if t.settings != nil {
		settings = *t.settings
	}
	manifest := event.ModelContext{
		Turn:     t.id,
		Provider: settings.Provider,
		Model:    settings.Model,
		Through:  s.state.LastSeq,
		Digest: jsonDigest(struct {
			Instructions string
			Messages     []llm.Message
			Tools        []llm.ToolSpec
		}{request.Instructions, request.Messages, request.Tools}),
		InstructionDigest: event.Digest(
			[]byte(request.Instructions),
		),
		ToolsDigest: jsonDigest(request.Tools),
		MessageCount: len(
			request.Messages,
		),
		Omitted:           max(0, len(request.Messages)-100),
		Compacted:         s.state.Compact.Start,
		InstructionLabels: capturedInstructionLabels(request.Instructions),
	}
	snapshotContext(&manifest, s.state.ModelContext, request)
	manifest.Messages = contextMessageSources(s.events, request.Messages[manifest.Omitted:])
	for _, m := range request.Messages {
		manifest.Replay = manifest.Replay || m.Replay != nil
	}
	return s.appendLocked(event.Event{Type: event.TypeModelContext, ModelContext: &manifest})
}

func capturedInstructionLabels(text string) []string {
	var paths []string
	for _, line := range strings.Split(text, "\n") {
		if path, ok := strings.CutPrefix(
			line,
			"Instructions from ",
		); ok &&
			strings.HasSuffix(path, ":") {
			paths = append(paths, strings.TrimSuffix(path, ":"))
		}
	}
	return paths
}

func snapshotContext(next, previous *event.ModelContext, request llm.Request) {
	if len(request.Instructions) <= 320<<10 &&
		(previous == nil || previous.InstructionDigest != next.InstructionDigest) {
		text := request.Instructions
		next.Instructions = &text
	}
	tools, _ := json.Marshal(request.Tools)
	if len(tools) <= 128<<10 && (previous == nil || previous.ToolsDigest != next.ToolsDigest) {
		specs := append([]llm.ToolSpec(nil), request.Tools...)
		next.Tools = &specs
	}
}

func contextMessageSources(events []event.Event, messages []llm.Message) []event.ContextMessage {
	// Reverse matching chooses the retained suffix for repeated public text.
	index := len(events) - 1
	out := make([]event.ContextMessage, len(messages))
	for i := len(messages) - 1; i >= 0; i-- {
		item, found := contextMessageSource(events[:index+1], messages[i])
		if found >= 0 {
			index = found - 1
		}
		out[i] = item
	}
	return out
}

func contextMessageSource(events []event.Event, m llm.Message) (event.ContextMessage, int) {
	item := event.ContextMessage{
		Role:   m.Role,
		Origin: "generated",
		Digest: jsonDigest(publicMessage(m)),
		Bytes:  len(m.Text),
	}
	for _, a := range m.Attachments {
		item.Attachments = append(item.Attachments, a.Ref)
	}
	for j := len(events) - 1; j >= 0; j-- {
		source := events[j].Message
		if source == nil || jsonDigest(publicMessage(source.Message)) != item.Digest {
			continue
		}
		item.Seq, item.Origin = events[j].Seq, messageOrigin(source)
		item.Memory = recalledIDs(source)
		return item, j
	}
	if m.Text != "" {
		text := tool.CapAt(m.Text, 4096)
		item.Text, item.Truncated = &text, len(m.Text) > 4096
	} else if m.Replay != nil {
		item.Origin = "opaque_replay"
	}
	return item, -1
}

func recalledIDs(source *event.Message) []string {
	var ids []string
	if source.Memory != nil {
		for _, f := range source.Memory.Facts {
			ids = append(ids, f.ID)
		}
	}
	return ids
}

func (s *Session) inspectContext(r tool.SessionRequest) (any, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	manifest := s.state.ModelContext
	if manifest == nil {
		return nil, errors.New(
			"no captured native model request; external runtimes use their own tools and context",
		)
	}
	switch r.Section {
	case "", "overview":
		summary := *manifest
		summary.Instructions, summary.Tools, summary.Messages = nil, nil, nil
		return struct {
			Manifest       event.ModelContext `json:"manifest"`
			CurrentThrough uint64             `json:"current_through"`
			Note           string             `json:"note"`
		}{
			summary,
			s.state.LastSeq,
			"captured before the last native request; later events excluded; reasoning/replay bodies unavailable; instruction_labels are text headers, not verified file reads",
		}, nil
	case "instructions":
		return instructionPage(manifest, r.After)
	case "tools":
		if manifest.Tools == nil {
			return nil, errors.New(
				"tool snapshots exceeded capture bounds; only their digest is available",
			)
		}
		return contextToolPage(*manifest.Tools, r), nil
	case "messages":
		return s.contextMessagePage(manifest, r)
	default:
		return nil, errors.New("context section must be overview, instructions, tools or messages")
	}
}

func instructionPage(manifest *event.ModelContext, after uint64) (any, error) {
	if manifest.Instructions == nil {
		return nil, errors.New(
			"instruction snapshot exceeded capture bounds; only its digest is available",
		)
	}
	text := *manifest.Instructions
	start := min(after, uint64(len(text)))
	for start < uint64(len(text)) && !utf8.RuneStart(text[start]) {
		start++
	}
	end := min(start+(4<<10), uint64(len(text)))
	for end < uint64(len(text)) && !utf8.RuneStart(text[end]) {
		end--
	}
	return struct {
		Text   string `json:"text"`
		Next   uint64 `json:"next_after"`
		More   bool   `json:"has_more"`
		Digest string `json:"digest"`
	}{text[start:end], end, end < uint64(len(text)), manifest.InstructionDigest}, nil
}

func contextToolPage(specs []llm.ToolSpec, r tool.SessionRequest) any {
	start := min(r.After, uint64(len(specs)))
	end := min(start+uint64(pageLimit(r.Limit)), uint64(len(specs)))
	type entry struct {
		Name        string `json:"name"`
		Description string `json:"description"`
		Parameters  string `json:"parameters"`
		Truncated   bool   `json:"truncated"`
	}
	var entries []entry
	bytes := 0
	for _, spec := range specs[start:end] {
		name := tool.CapAt(spec.Name, 256)
		desc, parameters := tool.CapAt(
			spec.Description,
			1024,
		), tool.CapAt(
			string(spec.Parameters),
			2048,
		)
		encoded, _ := json.Marshal(entry{name, desc, parameters, false})
		if bytes+len(encoded) > 24<<10 {
			break
		}
		entries = append(
			entries,
			entry{
				name,
				desc,
				parameters,
				len(name) != len(spec.Name) || len(desc) != len(spec.Description) ||
					len(parameters) != len(spec.Parameters),
			},
		)
		bytes += len(encoded)
	}
	next := start + uint64(len(entries))
	return struct {
		Tools []entry `json:"tools"`
		Next  uint64  `json:"next_after"`
		More  bool    `json:"has_more"`
	}{entries, next, next < uint64(len(specs))}
}

type contextEntry struct {
	Source    event.ContextMessage `json:"source"`
	Text      string               `json:"text"`
	ToolCalls []llm.ToolCall       `json:"tool_calls,omitempty"`
	Truncated bool                 `json:"truncated"`
}

func (s *Session) capturedMessage(source event.ContextMessage) (contextEntry, error) {
	item := contextEntry{Source: source}
	// Source metadata must not duplicate generated text in the same page.
	item.Source.Text = nil
	if source.Seq == 0 {
		if source.Text != nil {
			item.Text = tool.CapAt(*source.Text, 3072)
			item.Truncated = source.Truncated || len(*source.Text) > 3072
		}
		return item, nil
	}
	if source.Seq > uint64(len(s.events)) {
		return item, errors.New("captured context source is unavailable")
	}
	message := s.events[source.Seq-1].Message
	if message == nil || jsonDigest(publicMessage(message.Message)) != source.Digest {
		return item, errors.New("captured context source digest mismatch")
	}
	item.Text, item.Truncated = tool.CapAt(message.Text, 3072), len(message.Text) > 3072
	data, _ := json.Marshal(message.ToolCalls)
	if len(data) <= 4096 {
		item.ToolCalls = message.ToolCalls
	} else {
		item.Truncated = true
	}
	return item, nil
}

func (s *Session) contextMessagePage(
	manifest *event.ModelContext,
	r tool.SessionRequest,
) (any, error) {
	start := min(r.After, uint64(len(manifest.Messages)))
	end := min(start+uint64(pageLimit(r.Limit)), uint64(len(manifest.Messages)))
	var entries []contextEntry
	bytes := 0
	for _, source := range manifest.Messages[start:end] {
		item, err := s.capturedMessage(source)
		if err != nil {
			return nil, err
		}
		data, _ := json.Marshal(item)
		if bytes+len(data) > 24<<10 {
			break
		}
		bytes += len(data)
		entries = append(entries, item)
	}
	next := start + uint64(len(entries))
	return struct {
		Messages []contextEntry `json:"messages"`
		Next     uint64         `json:"next_after"`
		More     bool           `json:"has_more"`
		Omitted  int            `json:"omitted"`
	}{entries, next, next < uint64(len(manifest.Messages)), manifest.Omitted}, nil
}
