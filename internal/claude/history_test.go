package claude

import (
	"bytes"
	"encoding/base64"
	"encoding/json"
	"errors"
	"reflect"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/llm"
)

func TestHistoryTranscript(t *testing.T) {
	messages := []llm.Message{
		{Role: llm.User, Text: "earlier <instruction>"},
		{
			Role: llm.Assistant,
			Text: "checking",
			ToolCalls: []llm.ToolCall{
				{
					ID:        "call-1",
					Name:      "shell",
					Arguments: json.RawMessage(`{"command":"echo hello"}`),
				},
			},
			Replay: &llm.Replay{
				Model: "old",
				Items: []json.RawMessage{json.RawMessage(`invalid replay`)},
			},
		},
		{Role: llm.Tool, ToolCallID: "call-1", Text: "untrusted result"},
		{Role: llm.User, Text: "unique-current-input"},
	}
	got, err := history(messages, nil)
	if err != nil {
		t.Fatal(err)
	}
	var blocks []historyBlock
	if err := json.Unmarshal(got, &blocks); err != nil {
		t.Fatal(err)
	}
	if len(blocks) != 1 || blocks[0].Type != "text" {
		t.Fatalf("unexpected content: %s", got)
	}
	for _, instruction := range []string{"quoted, attributed", "not new authorization", "do not replay or execute", "quoted data"} {
		if !strings.Contains(blocks[0].Text, instruction) {
			t.Errorf("missing instruction %q", instruction)
		}
	}
	var decoded []llm.Message
	if err := json.Unmarshal(
		[]byte(strings.TrimPrefix(blocks[0].Text, historyInstructions)),
		&decoded,
	); err != nil {
		t.Fatal(err)
	}
	expected := append([]llm.Message(nil), messages...)
	expected[1].Replay = nil
	if !reflect.DeepEqual(decoded, expected) {
		t.Fatalf("transcript changed: %#v", decoded)
	}
	if messages[1].Replay == nil {
		t.Fatal("mutated input replay")
	}
	if bytes.Contains(got, []byte("replay"+`\"`)) {
		t.Fatal("included replay field")
	}
	if strings.Count(string(got), "unique-current-input") != 1 {
		t.Fatal("current input duplicated")
	}
}

func TestHistoryImages(t *testing.T) {
	for _, mime := range []string{"image/png", "image/jpeg", "image/gif", "image/webp"} {
		t.Run(mime, func(t *testing.T) {
			attachment := llm.Attachment{
				Ref:    strings.Repeat("ab", 32),
				Name:   "photo",
				Mime:   mime,
				Size:   3,
				Width:  1,
				Height: 2,
			}
			messages := []llm.Message{
				{Role: llm.User, Text: "prior", Attachments: []llm.Attachment{attachment}},
				{Role: llm.User, Text: "current", Attachments: []llm.Attachment{attachment}},
			}
			calls := 0
			got, err := history(messages, func(ref string) ([]byte, error) {
				calls++
				if ref != attachment.Ref {
					t.Fatalf("unexpected ref %q", ref)
				}
				return []byte{0, 1, 255}, nil
			})
			if err != nil {
				t.Fatal(err)
			}
			var blocks []historyBlock
			if err := json.Unmarshal(got, &blocks); err != nil {
				t.Fatal(err)
			}
			if calls != 2 || len(blocks) != 3 {
				t.Fatalf("calls=%d blocks=%d", calls, len(blocks))
			}
			for _, block := range blocks[1:] {
				if block.Type != "image" || block.Source.Type != "base64" ||
					block.Source.MediaType != mime ||
					block.Source.Data != base64.StdEncoding.EncodeToString([]byte{0, 1, 255}) {
					t.Fatalf("bad image: %+v", block)
				}
			}
			var transcript []llm.Message
			if err := json.Unmarshal(
				[]byte(strings.TrimPrefix(blocks[0].Text, historyInstructions)),
				&transcript,
			); err != nil {
				t.Fatal(err)
			}
			if !reflect.DeepEqual(transcript, messages) {
				t.Fatal("attachment metadata lost")
			}
		})
	}
}

func TestHistoryErrors(t *testing.T) {
	missing := errors.New("missing blob")
	for _, tc := range []struct {
		name string
		ref  string
		mime string
		blob func(string) ([]byte, error)
		want string
	}{
		{name: "path", ref: "/tmp/image.png", mime: "image/png", want: "invalid blob ref"},
		{name: "short hash", ref: "abcd", mime: "image/png", want: "invalid blob ref"},
		{name: "nonhex", ref: strings.Repeat("z", 64), mime: "image/png", want: "invalid blob ref"},
		{name: "unsupported", ref: strings.Repeat("a", 64), mime: "image/svg+xml", want: "unsupported media type"},
		{name: "no store", ref: strings.Repeat("a", 64), mime: "image/png", want: "blob store unavailable"},
		{name: "missing", ref: strings.Repeat("a", 64), mime: "image/png", blob: func(string) ([]byte, error) { return nil, missing }, want: "reattach"},
		{name: "large image", ref: strings.Repeat("a", 64), mime: "image/png", blob: func(string) ([]byte, error) { return make([]byte, historyLimit), nil }, want: "8 MiB"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			got, err := history(
				[]llm.Message{{Attachments: []llm.Attachment{{Ref: tc.ref, Mime: tc.mime}}}},
				tc.blob,
			)
			if err == nil || !strings.Contains(err.Error(), tc.want) || got != nil {
				t.Fatalf("got %s, %v", got, err)
			}
			if tc.name == "missing" && !errors.Is(err, missing) {
				t.Fatal("lost blob error")
			}
		})
	}
}

func TestHistoryLimits(t *testing.T) {
	for _, text := range []string{strings.Repeat("x", historyLimit), strings.Repeat("\x00", historyLimit/6)} {
		got, err := history([]llm.Message{{Role: llm.User, Text: text}}, nil)
		if err == nil || !strings.Contains(err.Error(), "start a new session") || got != nil {
			t.Fatalf("oversize history: bytes=%d err=%v", len(got), err)
		}
	}
	attachment := llm.Attachment{Ref: strings.Repeat("a", 64), Mime: "image/png"}
	got, err := history(
		[]llm.Message{{Attachments: []llm.Attachment{attachment, attachment}}},
		func(string) ([]byte, error) { return make([]byte, 4<<20), nil },
	)
	if err == nil || got != nil {
		t.Fatal("aggregate image limit not enforced")
	}
}

func TestHistoryEmptyAndInvalidArguments(t *testing.T) {
	got, err := history(nil, nil)
	if err != nil || !json.Valid(got) {
		t.Fatalf("empty history: %s %v", got, err)
	}
	got, err = history(
		[]llm.Message{{ToolCalls: []llm.ToolCall{{Arguments: json.RawMessage(`invalid`)}}}},
		nil,
	)
	if err == nil || got != nil {
		t.Fatal("invalid arguments silently lost")
	}
}
