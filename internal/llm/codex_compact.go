package llm

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"maps"
	"slices"
	"strings"
)

var _ Compactor = (*Codex)(nil)

// Compact requests one native checkpoint; the caller owns retries.
func (c *Codex) Compact(ctx context.Context, request Request) (Response, error) {
	structured := c.structuredBody(request)
	structured.Input = append(structured.Input, struct {
		Type string `json:"type"`
	}{Type: "compaction_trigger"})
	body, err := json.Marshal(structured)
	if err != nil {
		return Response{}, err
	}
	return c.singleAttemptMode(ctx, request.Session, body, nopStream{}, true)
}

// ReplaySize counts the bytes of a compatible checkpoint as a conservative
// proxy for its tokens. Reasoning replay is left out, as before checkpoints:
// its ciphertext runs to several times the reasoning tokens, and counting it
// would compact long tool loops far too early.
func (c *Codex) ReplaySize(message Message) int {
	replay := c.replay(message)
	// full generation output is already counted through its text and calls.
	if replay == nil || replay.Provider == codexOutputReplay {
		return 0
	}
	size := 0
	for _, item := range replay.Items {
		if checkpointItem(item) {
			size += len(item)
		}
	}
	return size
}

// checkpointItem reports whether a replay item is a compaction checkpoint.
func checkpointItem(item json.RawMessage) bool {
	// estimates run before every model call over the whole conversation:
	// skip decoding the reasoning ciphertext, which cannot hold a quote.
	if !bytes.Contains(item, []byte(`"compaction`)) {
		return false
	}
	var head struct {
		Type string `json:"type"`
	}
	return json.Unmarshal(item, &head) == nil &&
		(head.Type == "compaction" || head.Type == "compaction_summary")
}

func (c *Codex) readCompaction(reader io.Reader) (Response, bool, error) {
	var result Response
	observed := false
	items := make(map[int]json.RawMessage)
	err := readSSE(reader, func(data []byte) (bool, error) {
		var event responseEvent
		if err := json.Unmarshal(data, &event); err != nil {
			return false, fmt.Errorf("decode codex compaction event: %w", err)
		}
		switch event.Type {
		case "response.output_item.done":
			observed = true
			items[event.OutputIndex] = event.Item
		case "response.completed":
			observed = true
			result.Usage = event.Response.Usage.usage()
			output, err := compactionOutput(data, items)
			if err != nil {
				return true, err
			}
			checkpoint, err := compactionCheckpoint(output)
			if err != nil {
				return true, err
			}
			result = Response{
				Message: Message{
					Role: Assistant,
					Replay: &Replay{
						Provider: "codex",
						Model:    c.model,
						Items:    []json.RawMessage{checkpoint},
					},
				},
				Usage: event.Response.Usage.usage(),
			}
			return true, nil
		case "response.failed", "response.incomplete", "error":
			result.Usage = event.Response.Usage.usage()
			return true, terminalError(event)
		case "response.created", "response.queued", "response.in_progress":
		default:
			observed = true
		}
		return false, nil
	})
	return result, observed, err
}

// compactionOutput uses terminal output whenever the field is present, including null.
func compactionOutput(data []byte, items map[int]json.RawMessage) ([]json.RawMessage, error) {
	var event struct {
		Response struct {
			Output json.RawMessage `json:"output"`
		} `json:"response"`
	}
	if err := json.Unmarshal(data, &event); err != nil {
		return nil, err
	}
	if event.Response.Output != nil {
		var output []json.RawMessage
		if err := json.Unmarshal(event.Response.Output, &output); err != nil {
			return nil, err
		}
		return output, nil
	}
	output := make([]json.RawMessage, 0, len(items))
	for _, index := range slices.Sorted(maps.Keys(items)) {
		output = append(output, items[index])
	}
	return output, nil
}

func compactionCheckpoint(output []json.RawMessage) (json.RawMessage, error) {
	var checkpoint json.RawMessage
	for _, raw := range output {
		candidate, err := compactionItem(raw)
		if err != nil {
			return nil, err
		}
		if !candidate {
			continue
		}
		if checkpoint != nil {
			return nil, errors.New("codex compaction requires exactly one completed checkpoint")
		}
		checkpoint = append(json.RawMessage(nil), raw...)
	}
	if checkpoint == nil {
		return nil, errors.New("codex compaction requires exactly one completed checkpoint")
	}
	return checkpoint, nil
}

// compactionItem validates checkpoint contents and rejects tool work during compaction.
func compactionItem(raw json.RawMessage) (bool, error) {
	var item struct {
		Type      string `json:"type"`
		Encrypted string `json:"encrypted_content"`
	}
	if err := json.Unmarshal(raw, &item); err != nil {
		return false, fmt.Errorf("decode codex checkpoint: %w", err)
	}
	switch item.Type {
	case "message", "reasoning":
		return false, nil
	case "compaction", "compaction_summary":
		if strings.TrimSpace(item.Encrypted) == "" {
			return false, errors.New("codex compaction returned an invalid encrypted checkpoint")
		}
		return true, nil
	default:
		return false, fmt.Errorf("codex compaction returned unexpected output item %q", item.Type)
	}
}
