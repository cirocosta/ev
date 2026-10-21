package llm

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"strings"
	"testing"
	"time"
)

func TestCodexCompactCheckpoint(t *testing.T) {
	checkpoint := `{"type":"compaction","encrypted_content":"cipher","extra":true}`
	c := newCodex(
		t,
		ownedHome(t, "tok"),
		"",
		fakeOpenAI{responses: func(w http.ResponseWriter, _ *http.Request) {
			writeSSE(w, sse(`{"type":"response.completed","response":{"output":[`+checkpoint+`]}}`))
		}},
	)
	var compactor Compactor = c
	response, err := compactor.Compact(context.Background(), Request{})
	if err != nil {
		t.Fatal(err)
	}
	if response.Message.Replay == nil || string(response.Message.Replay.Items[0]) != checkpoint {
		t.Fatalf("checkpoint: %+v", response)
	}
}

func TestCodexCompactFinalValidation(t *testing.T) {
	checkpoint := `{"type":"compaction","encrypted_content":"cipher"}`
	for name, output := range map[string]string{
		"missing": "[]", "null": "null", "multiple": "[" + checkpoint + "," + checkpoint + "]",
		"tool": "[{\"type\":\"function_call\"}]", "empty": "[{\"type\":\"compaction\",\"encrypted_content\":\"\"}]",
		"malformed":  "[{\"type\":\"compaction\",\"encrypted_content\":123}]",
		"extra tool": "[" + checkpoint + `,{"type":"function_call"}]`,
	} {
		t.Run(name, func(t *testing.T) {
			calls := 0
			c := newCodex(
				t,
				ownedHome(t, "tok"),
				"",
				fakeOpenAI{responses: func(w http.ResponseWriter, _ *http.Request) {
					calls++
					writeSSE(
						w,
						sse(
							`{"type":"response.output_item.done","output_index":0,"item":`+checkpoint+`}`,
							`{"type":"response.completed","response":{"output":`+output+`}}`,
						),
					)
				}},
			)
			response, err := c.Compact(context.Background(), Request{})
			if err == nil || response.Message.Replay != nil || calls != 1 {
				t.Fatalf("response=%+v err=%v calls=%d", response, err, calls)
			}
		})
	}
}

func TestCodexCompactRequestAndReplay(t *testing.T) {
	checkpoint := `{"type":"compaction","encrypted_content":"cipher\\u0041","unknown":{"a":1}}`
	calls := 0
	c := newCodex(
		t,
		ownedHome(t, "tok"),
		"",
		fakeOpenAI{responses: func(w http.ResponseWriter, r *http.Request) {
			calls++
			data, err := io.ReadAll(r.Body)
			if err != nil {
				t.Fatal(err)
			}
			if r.Header.Get("Authorization") != "Bearer tok" ||
				r.Header.Get("session-id") != "session" {
				t.Errorf("headers: %v", r.Header)
			}
			if calls == 1 {
				if r.Header.Get("x-codex-beta-features") != "remote_compaction_v2" {
					t.Error("missing beta")
				}
				for _, part := range []string{`"type":"compaction_trigger"`, `"instructions":"rules"`, `"name":"shell"`, `"type":"input_image"`, `"type":"function_call_output"`, `"effort":"high"`} {
					if !strings.Contains(string(data), part) {
						t.Errorf("missing %s: %s", part, data)
					}
				}
				var body responseRequest
				if err := json.Unmarshal(data, &body); err != nil {
					t.Fatal(err)
				}
				last := body.Input[len(body.Input)-1].(map[string]any)
				if last["type"] != "compaction_trigger" {
					t.Fatal("trigger not last")
				}
				writeSSE(
					w,
					sse(`{"type":"response.completed","response":{"output":[`+checkpoint+`]}}`),
				)
			} else {
				if !strings.Contains(string(data), checkpoint) ||
					strings.Contains(string(data), "compaction_trigger") {
					t.Fatalf("replay: %s", data)
				}
				writeSSE(w, sse(completed))
			}
		}},
	)
	response, err := c.Compact(
		context.Background(),
		Request{
			Session:      "session",
			Instructions: "rules",
			Tools:        []ToolSpec{{Name: "shell", Parameters: json.RawMessage(`{}`)}},
			Messages: []Message{
				{
					Role:        User,
					Text:        "hi",
					Attachments: []Attachment{{Ref: "img", Mime: "image/png"}},
				},
				{Role: Tool, ToolCallID: "call", Text: "done"},
			},
			Blob: func(string) ([]byte, error) { return []byte("img"), nil },
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	if response.Message.Text != "" || len(response.Message.ToolCalls) != 0 ||
		response.Message.Role != Assistant ||
		response.Message.Replay.Provider != "codex" {
		t.Fatalf("message: %+v", response.Message)
	}
	if c.ReplaySize(response.Message) != len(checkpoint) {
		t.Fatal("replay size")
	}
	if _, err := c.Complete(
		context.Background(),
		Request{Session: "session", Messages: []Message{response.Message}},
		nil,
	); err != nil {
		t.Fatal(err)
	}
}

func TestCodexCompactFailures(t *testing.T) {
	for _, kind := range []string{"transport", "cancel", "truncated", "http"} {
		t.Run(kind, func(t *testing.T) {
			calls := 0
			ctx, cancel := context.WithCancel(context.Background())
			defer cancel()
			c := newCodex(
				t,
				ownedHome(t, "tok"),
				"",
				roundTripFunc(func(r *http.Request) (*http.Response, error) {
					calls++
					if kind == "cancel" {
						cancel()
						return nil, ctx.Err()
					}
					if kind == "transport" {
						return nil, io.ErrUnexpectedEOF
					}
					return fakeOpenAI{responses: func(w http.ResponseWriter, _ *http.Request) {
						if kind == "http" {
							w.WriteHeader(503)
							return
						}
						writeSSE(
							w,
							sse(
								`{"type":"response.output_item.done","item":{"type":"compaction","encrypted_content":"stale"}}`,
							),
						)
					}}.RoundTrip(r)
				}),
			)
			response, err := c.Compact(ctx, Request{})
			if err == nil || calls != 1 || response.Message.Replay != nil {
				t.Fatalf("response=%+v err=%v calls=%d", response, err, calls)
			}
			if kind == "cancel" && !errors.Is(err, context.Canceled) {
				t.Fatal(err)
			}
		})
	}
}

func TestCodexCompactAliasAndReplayScope(t *testing.T) {
	raw := json.RawMessage(
		`{ "type":"compaction_summary", "encrypted_content":"cipher", "unknown":9007199254740993 }`,
	)
	checkpoint, err := compactionCheckpoint([]json.RawMessage{raw})
	if err != nil || string(checkpoint) != string(raw) {
		t.Fatalf("checkpoint=%s error=%v", checkpoint, err)
	}
	c := newCodex(t, ownedHome(t, "tok"), "", fakeOpenAI{})
	for _, test := range []struct {
		provider, model string
		want            int
	}{
		{"codex", "gpt-test", len(raw)}, {"", "gpt-test", len(raw)}, {"other", "gpt-test", 0}, {"codex", "other", 0},
	} {
		message := Message{
			Replay: &Replay{
				Provider: test.provider,
				Model:    test.model,
				Items:    []json.RawMessage{raw},
			},
		}
		if got := c.ReplaySize(message); got != test.want {
			t.Fatalf("size=%d want=%d", got, test.want)
		}
	}
	// reasoning ciphertext is not a checkpoint and stays out of estimates.
	reasoning := json.RawMessage(`{"type":"reasoning","encrypted_content":"` +
		strings.Repeat("x", 4096) + `"}`)
	mixed := Message{Replay: &Replay{
		Provider: "codex", Model: "gpt-test", Items: []json.RawMessage{reasoning, raw},
	}}
	if got := c.ReplaySize(mixed); got != len(raw) {
		t.Fatalf("mixed size=%d want=%d", got, len(raw))
	}
}

func TestCodexCompactRefreshesWithoutRetry(t *testing.T) {
	calls, refreshes := 0, 0
	c := newCodex(t, ownedHome(t, "old"), "", fakeOpenAI{
		responses: func(w http.ResponseWriter, _ *http.Request) { calls++; w.WriteHeader(401) },
		token: func(w http.ResponseWriter, _ *http.Request) {
			refreshes++
			_ = json.NewEncoder(w).
				Encode(map[string]any{"access_token": jwt(t, time.Now().Add(time.Hour), "acct"), "refresh_token": "fresh", "expires_in": 3600})
		},
	})
	_, err := c.Compact(context.Background(), Request{})
	if err == nil || !Transient(err) || calls != 1 || refreshes != 1 {
		t.Fatalf("err=%v calls=%d refreshes=%d", err, calls, refreshes)
	}
}

func TestCodexCompactStreamedCompletion(t *testing.T) {
	checkpoint := `{"type":"compaction","encrypted_content":"cipher"}`
	for _, final := range []bool{false, true} {
		t.Run(map[bool]string{false: "streamed", true: "final"}[final], func(t *testing.T) {
			output := `[{"type":"message","role":"assistant","content":[]},{"type":"reasoning","summary":[]},` + checkpoint + `]`
			terminal := `{"type":"response.completed","response":{}}`
			if final {
				terminal = `{"type":"response.completed","response":{"output":` + output + `}}`
			}
			c := &Codex{model: "test"}
			response, _, err := c.readCompaction(strings.NewReader(sse(
				`{"type":"response.output_item.added","output_index":2,"item":{"type":"compaction","encrypted_content":"partial"}}`,
				`{"type":"response.output_item.done","output_index":2,"item":`+checkpoint+`}`,
				`{"type":"response.output_item.done","output_index":0,"item":{"type":"message","role":"assistant","content":[]}}`,
				terminal,
			)))
			if err != nil || response.Message.Replay == nil ||
				string(response.Message.Replay.Items[0]) != checkpoint {
				t.Fatalf("response=%+v error=%v", response, err)
			}
		})
	}
}

func TestCodexCompactTerminalUsageOnError(t *testing.T) {
	checkpoint := `{"type":"compaction","encrypted_content":"cipher"}`
	for _, kind := range []string{"response.completed", "response.incomplete", "response.failed"} {
		t.Run(kind, func(t *testing.T) {
			c := &Codex{}
			response, _, err := c.readCompaction(strings.NewReader(sse(
				`{"type":"` + kind + `","response":{"output":[` + checkpoint + `,` + checkpoint + `],"usage":{"input_tokens":123,"output_tokens":42}}}`,
			)))
			if err == nil || response.Message.Replay != nil || response.Usage.InputTokens != 123 ||
				response.Usage.OutputTokens != 42 {
				t.Fatalf("response=%+v error=%v", response, err)
			}
		})
	}
}

func TestCodexCompactStreamSafety(t *testing.T) {
	checkpoint := `{"type":"compaction","encrypted_content":"cipher"}`
	done := `{"type":"response.output_item.done","output_index":0,"item":` + checkpoint + `}`
	for name, events := range map[string][]string{
		"partial only":      {`{"type":"response.output_item.added","item":` + checkpoint + `}`, `{"type":"response.completed","response":{}}`},
		"truncated":         {done},
		"incomplete":        {done, `{"type":"response.incomplete","response":{}}`},
		"multiple streamed": {done, `{"type":"response.output_item.done","output_index":1,"item":` + checkpoint + `}`, `{"type":"response.completed","response":{}}`},
		"streamed tool":     {done, `{"type":"response.output_item.done","output_index":1,"item":{"type":"function_call"}}`, `{"type":"response.completed","response":{}}`},
	} {
		t.Run(name, func(t *testing.T) {
			c := &Codex{}
			response, _, err := c.readCompaction(strings.NewReader(sse(events...)))
			if err == nil || response.Message.Replay != nil {
				t.Fatalf("response=%+v error=%v", response, err)
			}
		})
	}
}

func TestCodexCompactFinalOverridesStream(t *testing.T) {
	checkpoint := `{"type":"compaction","encrypted_content":"final"}`
	c := &Codex{}
	response, _, err := c.readCompaction(strings.NewReader(sse(
		`{"type":"response.output_item.done","output_index":0,"item":{"type":"compaction","encrypted_content":"stale"}}`,
		`{"type":"response.completed","response":{"output":[`+checkpoint+`]}}`,
	)))
	if err != nil || response.Message.Replay == nil ||
		string(response.Message.Replay.Items[0]) != checkpoint {
		t.Fatalf("response=%+v error=%v", response, err)
	}
}
