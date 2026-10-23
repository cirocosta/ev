package apicontract

import (
	"encoding/json"
	"strings"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/voice"
	"github.com/cirocosta/ev/sdk/go/message"
)

type fixture struct {
	Name   string          `json:"name"`
	Schema string          `json:"schema"`
	Valid  bool            `json:"valid"`
	Value  json.RawMessage `json:"value"`
}

// Fixtures returns deterministic wire examples for a standards-compliant validator.
func Fixtures() ([]byte, error) {
	fixtures := []fixture{}
	for _, sample := range samples() {
		value, err := json.Marshal(sample.value)
		if err != nil {
			return nil, err
		}
		fixtures = append(fixtures, fixture{
			Name: sample.name, Schema: sample.schema, Valid: sample.valid, Value: value,
		})
	}
	data, err := json.MarshalIndent(fixtures, "", "  ")
	return append(data, '\n'), err
}

type sample struct {
	name, schema string
	valid        bool
	value        any
}

func samples() []sample {
	at := time.Date(2026, 10, 23, 0, 0, 0, 0, time.UTC)
	return []sample{
		{
			"fork valid sequence",
			requestPointer("/v1/sessions/{id}/fork", "post"),
			true,
			map[string]any{"id": "0123456789abcdef0123456789abcdef", "seq": 1},
		},
		{
			"aside valid input",
			requestPointer("/v1/sessions/{id}/aside", "post"),
			true,
			map[string]any{
				"id":  "0123456789abcdef0123456789abcdef",
				"seq": 1,
				"input": map[string]any{
					"id":   "1123456789abcdef0123456789abcdef",
					"mode": "queue",
					"text": "Question",
				},
			},
		},
		{
			"create omitted defaults", requestPointer("/v1/sessions", "post"), true,
			map[string]any{"id": "0123456789abcdef0123456789abcdef"},
		},
		{
			"create null defaults",
			requestPointer("/v1/sessions", "post"),
			true,
			map[string]any{
				"id":       "0123456789abcdef0123456789abcdef",
				"provider": nil,
				"effort":   nil,
				"general":  nil,
			},
		},
		{
			"memory normalized text",
			requestPointer("/v1/memory/facts", "post"),
			true,
			map[string]any{"level": "machine", "text": "x" + strings.Repeat(" ", 400)},
		},
		{
			"project create null previous",
			requestPointer("/v1/projects/{alias}", "put"),
			true,
			map[string]any{
				"definition": map[string]any{
					"repository":  "https://example.invalid/repo.git",
					"base_branch": "main",
				},
				"previous": nil,
			},
		},
		{
			"project null definition",
			requestPointer("/v1/projects/{alias}", "put"),
			false,
			map[string]any{"definition": nil, "previous": nil},
		},
		{
			"project invalid previous",
			requestPointer("/v1/projects/{alias}", "put"),
			false,
			map[string]any{
				"definition": map[string]any{
					"repository":  "https://example.invalid/repo.git",
					"base_branch": "main",
				},
				"previous": 12,
			},
		},
		{
			"project removal null previous",
			requestPointer("/v1/projects/{alias}", "delete"),
			false,
			map[string]any{"previous": nil},
		},
		{
			"project session null id",
			requestPointer("/v1/project-sessions", "post"),
			false,
			map[string]any{
				"id":            nil,
				"alias":         "example",
				"endpoint_hash": "example",
				"repository":    "example",
			},
		},
		{
			"routine null name",
			requestPointer("/v1/routines", "post"),
			false,
			map[string]any{
				"id":     "0123456789abcdef0123456789abcdef",
				"name":   nil,
				"prompt": "example",
				"cwd":    "/example",
			},
		},
		{
			"fork null sequence",
			requestPointer("/v1/sessions/{id}/fork", "post"),
			false,
			map[string]any{"id": "0123456789abcdef0123456789abcdef", "seq": nil},
		},
		{
			"fork zero sequence",
			requestPointer("/v1/sessions/{id}/fork", "post"),
			false,
			map[string]any{"id": "0123456789abcdef0123456789abcdef", "seq": 0},
		},
		{"create missing id", requestPointer("/v1/sessions", "post"), false, map[string]any{}},
		{
			"input invalid mode", requestPointer("/v1/sessions/{id}/input", "post"), false,
			map[string]any{"id": "0123456789abcdef0123456789abcdef", "mode": "invalid"},
		},
		{
			"input unknown field",
			requestPointer("/v1/sessions/{id}/input", "post"),
			false,
			map[string]any{
				"id":      "0123456789abcdef0123456789abcdef",
				"mode":    "queue",
				"unknown": true,
			},
		},
		{
			"empty metadata change",
			requestPointer("/v1/sessions/{id}/meta", "post"),
			true,
			map[string]any{},
		},
		{
			"error body", "#/components/schemas/api.ErrorBody", true,
			server.ErrorBody{Code: server.CodeInvalid, Error: "missing client header"},
		},
		{"nullable model lists", "#/components/schemas/api.Models", true, server.Models{}},
		{
			"live frame", "#/components/schemas/event.Event", true,
			event.Event{Time: at, Type: event.TypeLive, Live: &event.Live{}},
		},
		{
			"persisted embedded message",
			"#/components/schemas/event.Event",
			true,
			event.Event{
				Seq:  9007199254740993,
				Time: at,
				Type: event.TypeMessage,
				Message: &event.Message{
					Message: message.Message{
						Role: message.Assistant,
						Text: "ready",
						Replay: &message.Replay{
							Model: "example",
							Items: []json.RawMessage{json.RawMessage(`{"opaque":[1,null,"x"]}`)},
						},
					},
				},
			},
		},
		{
			"mismatched event payload", "#/components/schemas/event.Event", false,
			event.Event{Seq: 1, Time: at, Type: event.TypeInput},
		},
		{
			"voice state",
			voicePointer(),
			true,
			voice.StateFrame{Type: voice.FrameState, State: voice.State{Status: voice.StatusOff}},
		},
		{
			"voice level",
			voicePointer(),
			true,
			voice.LevelFrame{Type: voice.FrameLevel, Mic: 0.1, Out: 0.2},
		},
		{
			"voice transcript",
			voicePointer(),
			true,
			voice.TranscriptFrame{
				Type:  voice.FrameTranscript,
				ID:    "example",
				Role:  "user",
				Text:  "hello",
				Final: true,
			},
		},
		{
			"voice request",
			voicePointer(),
			true,
			voice.RequestFrame{
				Type:     voice.FrameRequest,
				ID:       "example",
				Input:    "input",
				Text:     "hello",
				Status:   voice.RequestAccepted,
				Revision: 2,
			},
		},
		{"voice ping", voicePointer(), true, voice.PingFrame{Type: voice.FramePing}},
		{
			"voice wrong discriminator",
			voicePointer(),
			false,
			voice.PingFrame{Type: voice.FrameState},
		},
		{"empty mutation response", "#/components/schemas/apicontract.empty", true, empty{}},
	}
}

func requestPointer(path, method string) string {
	return "#/paths/" + pointerToken(
		path,
	) + "/" + method + "/requestBody/content/application~1json/schema"
}

func pointerToken(value string) string {
	out := ""
	for _, r := range value {
		switch r {
		case '~':
			out += "~0"
		case '/':
			out += "~1"
		default:
			out += string(r)
		}
	}
	return out
}

func voicePointer() string {
	return "#/paths/~1v1~1voice~1events/get/responses/200/content/application~1x-ndjson/schema"
}
