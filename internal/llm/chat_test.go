package llm

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"
)

const (
	chatStop  = `{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}`
	chatTools = `{"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}`
)

func newChat(t *testing.T, handler http.HandlerFunc) *Chat {
	t.Helper()
	server := httptest.NewServer(handler)
	t.Cleanup(server.Close)
	chat, err := NewChat(
		ChatConfig{
			Name:    RouterName,
			Model:   "gpt-test",
			URL:     server.URL,
			Key:     func() (string, error) { return "secret-key", nil },
			Version: "test",
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	return chat
}

func TestChatRequestReplayAndImages(t *testing.T) {
	var body struct {
		Model         string
		Messages      []chatMessage
		Tools         []chatTool
		Stream        bool
		StreamOptions struct {
			IncludeUsage bool `json:"include_usage"`
		} `json:"stream_options"`
	}
	c := newChat(t, func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Authorization") != "Bearer secret-key" ||
			r.Header.Get("User-Agent") != "cirocosta/ev/test" {
			t.Errorf("headers = %v", r.Header)
		}
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			t.Error(err)
		}
		writeSSE(w, sse(chatStop, "[DONE]"))
	})
	replay := &Replay{
		Provider: "ai-model-router",
		Model:    "gpt-test",
		Items: []json.RawMessage{
			json.RawMessage(`{"reasoning":"private","reasoning_content":"thought"}`),
		},
	}
	req := Request{Instructions: "instructions", Messages: []Message{
		{
			Role:        User,
			Text:        "look",
			Attachments: []Attachment{{Ref: "image", Name: "a.png", Mime: "image/png"}},
		},
		{
			Role:      Assistant,
			Replay:    replay,
			ToolCalls: []ToolCall{{ID: "c1", Name: "shell", Arguments: json.RawMessage(`{"a":1}`)}},
		},
		{Role: Tool, ToolCallID: "c1", Text: "result"},
		{
			Role: Assistant,
			Text: "other",
			Replay: &Replay{
				Model: "gpt-test",
				Items: []json.RawMessage{
					json.RawMessage(`{"type":"reasoning","encrypted_content":"codex"}`),
				},
			},
		},
	}, Tools: []ToolSpec{{Name: "shell", Description: "run", Parameters: json.RawMessage(`{"type":"object"}`)}}, Blob: func(string) ([]byte, error) { return []byte("pixels"), nil }}
	if _, err := c.Complete(t.Context(), req, nil); err != nil {
		t.Fatal(err)
	}
	if body.Model != "gpt-test" || !body.Stream || !body.StreamOptions.IncludeUsage ||
		len(body.Tools) != 1 {
		t.Fatalf("body = %+v", body)
	}
	if len(body.Messages) != 5 || body.Messages[0].Role != "system" {
		t.Fatalf("messages = %+v", body.Messages)
	}
	if body.Messages[2].Content != nil || body.Messages[2].Reasoning != "private" ||
		body.Messages[2].ReasoningContent != "thought" {
		t.Errorf("assistant = %+v", body.Messages[2])
	}
	if body.Messages[3].ToolCallID != "c1" || body.Messages[4].Reasoning != "" {
		t.Errorf("history = %+v", body.Messages)
	}
	data, _ := json.Marshal(body.Messages[1].Content)
	if !strings.Contains(string(data), "data:image/png;base64,cGl4ZWxz") {
		t.Errorf("image = %s", data)
	}
	c.vision = new(false)
	if _, err := c.Complete(t.Context(), req, nil); err != nil {
		t.Fatal(err)
	}
	data, _ = json.Marshal(body.Messages[1].Content)
	if strings.Contains(string(data), "base64") ||
		!strings.Contains(string(data), "does not support image") {
		t.Errorf("nonvision = %s", data)
	}
}

func TestChatStreamToolsReasoningAndUsage(t *testing.T) {
	c := newChat(t, func(w http.ResponseWriter, _ *http.Request) {
		writeSSE(w, sse(
			`{"choices":[{"index":0,"delta":{"role":"assistant","reasoning_content":"think","reasoning":"reason"}}]}`,
			`{"choices":[{"index":0,"delta":{"content":"hello ","tool_calls":[{"index":1,"id":"b","type":"function","function":{"name":"read_","arguments":"{\"path\":"}},{"index":0,"id":"a","type":"function","function":{"name":"shell","arguments":"{}"}}]}}]}`,
			`{"choices":[{"index":0,"delta":{"content":"world","tool_calls":[{"index":1,"function":{"name":"file","arguments":"\"x\"}"}}]}}]}`,
			chatTools,
			`{"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":20,"prompt_tokens_details":{"cached_tokens":50},"completion_tokens_details":{"reasoning_tokens":10}}}`,
			"[DONE]",
		))
	})
	stream := new(recorder)
	got, err := c.Complete(t.Context(), Request{}, stream)
	if err != nil {
		t.Fatal(err)
	}
	if got.Message.Text != "hello world" || stream.text.String() != got.Message.Text ||
		stream.thinking != 1 {
		t.Errorf("output = %+v, %+v", got, stream)
	}
	calls := got.Message.ToolCalls
	if len(calls) != 2 || calls[0].ID != "a" || calls[1].Name != "read_file" ||
		string(calls[1].Arguments) != `{"path":"x"}` {
		t.Errorf("calls = %+v", calls)
	}
	if got.Usage != (Usage{InputTokens: 100, OutputTokens: 20, CachedInputTokens: 50, ReasoningTokens: 10}) ||
		got.Stats.FirstOutput <= 0 {
		t.Errorf("metrics = %+v", got)
	}
	if got.Message.Replay == nil || got.Message.Replay.Provider != "ai-model-router" ||
		got.Message.Replay.Model != "gpt-test" {
		t.Fatalf("replay = %+v", got.Message.Replay)
	}
}

func TestChatRejectsIncompleteOrInvalidCalls(t *testing.T) {
	call := `{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"a","type":"function","function":{"name":"shell","arguments":"{}"}}]}}]}`
	for _, tc := range []struct{ name, body string }{
		{"truncated", sse(call, chatTools)},
		{"unterminated done", sse(call, chatTools) + "data: [DONE]"},
		{"no finish", sse(call, "[DONE]")},
		{"wrong finish", sse(call, chatStop, "[DONE]")},
		{"missing calls", sse(chatTools, "[DONE]")},
		{"length", sse(`{"choices":[{"index":0,"delta":{},"finish_reason":"length"}]}`, "[DONE]")},
		{"after finish", sse(chatStop, call, "[DONE]")},
		{"invalid index", sse(`{"choices":[{"index":1,"delta":{"content":"wrong"}}]}`, chatStop, "[DONE]")},
		{"array arguments", sse(strings.Replace(call, `"arguments":"{}"`, `"arguments":"[]"`, 1), chatTools, "[DONE]")},
		{"duplicate IDs", sse(call, strings.Replace(call, `"index":0,"id":"a"`, `"index":1,"id":"a"`, 1), chatTools, "[DONE]")},
		{"changed identity", sse(call, strings.Replace(call, `"id":"a"`, `"id":"b"`, 1), chatTools, "[DONE]")},
		{"sparse index", sse(strings.Replace(call, `"index":0,"id":"a"`, `"index":128,"id":"a"`, 1), chatTools, "[DONE]")},
		{"missing name", sse(strings.Replace(call, `"name":"shell"`, `"name":""`, 1), chatTools, "[DONE]")},
		{"negative usage", sse(chatStop, `{"choices":[],"usage":{"prompt_tokens":-1}}`, "[DONE]")},
	} {
		t.Run(tc.name, func(t *testing.T) {
			requests := 0
			c := newChat(
				t,
				func(w http.ResponseWriter, _ *http.Request) { requests++; writeSSE(w, tc.body) },
			)
			got, err := c.Complete(t.Context(), Request{}, nil)
			if err == nil || len(got.Message.ToolCalls) != 0 || requests != 1 {
				t.Fatalf("response = %+v, err = %v, requests = %d", got, err, requests)
			}
		})
	}
}

func TestChatRetriesAndErrors(t *testing.T) {
	for _, status := range []int{401, 429, 500, 501, 502, 503, 504, 400} {
		t.Run(http.StatusText(status), func(t *testing.T) {
			count := 0
			c := newChat(t, func(w http.ResponseWriter, _ *http.Request) {
				count++
				if count == 1 {
					w.Header().Set("Retry-After", "0")
					w.WriteHeader(status)
					code := "failed"
					if status == http.StatusBadRequest {
						code = "context_length_exceeded"
					}
					_, _ = fmt.Fprintf(
						w,
						`{"error":{"code":%q,"message":"secret-key rejected"}}`,
						code,
					)
					return
				}
				writeSSE(w, sse(chatStop, "[DONE]"))
			})
			got, err := c.Complete(t.Context(), Request{}, nil)
			retry := status == 429 || status >= 500
			if retry {
				if err != nil || count != 2 || got.Stats.Retries != 1 {
					t.Fatalf("%+v %v attempts=%d", got, err, count)
				}
				return
			}
			if err == nil || errors.Is(err, ErrContextLimit) != (status == http.StatusBadRequest) ||
				strings.Contains(err.Error(), "secret-key") ||
				count != 1 {
				t.Errorf("err=%v attempts=%d", err, count)
			}
		})
	}
	t.Run("stream error after output", func(t *testing.T) {
		count := 0
		c := newChat(t, func(w http.ResponseWriter, _ *http.Request) {
			count++
			writeSSE(
				w,
				sse(
					`{"choices":[{"index":0,"delta":{"content":"visible"}}]}`,
					`{"error":{"code":"server_is_overloaded","message":"secret-key"}}`,
				),
			)
		})
		_, err := c.Complete(t.Context(), Request{}, nil)
		if err == nil || count != 1 || strings.Contains(err.Error(), "secret-key") {
			t.Fatalf("err=%v attempts=%d", err, count)
		}
	})
	t.Run("no redirects", func(t *testing.T) {
		c := newChat(t, func(w http.ResponseWriter, r *http.Request) {
			http.Redirect(w, r, "http://127.0.0.1:1/stolen", http.StatusTemporaryRedirect)
		})
		_, err := c.Complete(t.Context(), Request{}, nil)
		if err == nil || !strings.Contains(err.Error(), "307") {
			t.Fatal(err)
		}
	})
	t.Run("cancel", func(t *testing.T) {
		c := newChat(t, func(_ http.ResponseWriter, r *http.Request) {
			select {
			case <-r.Context().Done():
			case <-time.After(100 * time.Millisecond):
			}
		})
		ctx, cancel := context.WithTimeout(t.Context(), 20*time.Millisecond)
		defer cancel()
		_, err := c.Complete(ctx, Request{}, nil)
		if !errors.Is(err, context.DeadlineExceeded) {
			t.Fatal(err)
		}
	})
}

func TestReplayNeverCrossesProviderWithSameModel(t *testing.T) {
	c := newChat(
		t,
		func(w http.ResponseWriter, _ *http.Request) { writeSSE(w, sse(chatStop, "[DONE]")) },
	)
	codex := &Codex{model: c.Model()}
	request := Request{
		Messages: []Message{
			{
				Role: Assistant,
				Text: "answer",
				Replay: &Replay{
					Provider: "ai-model-router",
					Model:    c.Model(),
					Items:    []json.RawMessage{json.RawMessage(`{"reasoning_content":"private"}`)},
				},
			},
		},
	}
	body, err := codex.body(request)
	if err != nil || strings.Contains(string(body), "private") {
		t.Fatalf("codex received chat replay: %s, %v", body, err)
	}
}

func TestChatDoesNotRetryHiddenOutputOrCompactAfterOutput(t *testing.T) {
	for _, delta := range []string{
		`{"reasoning":"hidden"}`,
		`{"reasoning_content":"hidden"}`,
		`{"tool_calls":[{"index":0,"id":"c","function":{"name":"shell","arguments":"{}"}}]}`,
	} {
		for _, code := range []string{"context_length_exceeded", "server_is_overloaded"} {
			t.Run(delta+code, func(t *testing.T) {
				count := 0
				c := newChat(t, func(w http.ResponseWriter, _ *http.Request) {
					count++
					writeSSE(
						w,
						sse(
							`{"choices":[{"index":0,"delta":`+delta+`}]}`,
							`{"error":{"code":"`+code+`","message":"failed"}}`,
						),
					)
				})
				got, err := c.Complete(t.Context(), Request{}, nil)
				if err == nil || errors.Is(err, ErrContextLimit) || count != 1 ||
					len(got.Message.ToolCalls) > 0 {
					t.Fatalf("response=%+v err=%v requests=%d", got, err, count)
				}
			})
		}
	}
}

func TestChatRetriesOverloadBeforeOutput(t *testing.T) {
	count := 0
	c := newChat(t, func(w http.ResponseWriter, _ *http.Request) {
		count++
		if count == 1 {
			writeSSE(w, sse(`{"error":{"code":"server_is_overloaded","message":"busy"}}`))
			return
		}
		writeSSE(w, sse(chatStop, "[DONE]"))
	})
	got, err := c.Complete(t.Context(), Request{}, nil)
	if err != nil || count != 2 || got.Stats.Retries != 1 {
		t.Fatalf("response=%+v err=%v requests=%d", got, err, count)
	}
}

func TestChatReplayRequiresProviderAndModel(t *testing.T) {
	c := newChat(
		t,
		func(w http.ResponseWriter, _ *http.Request) { writeSSE(w, sse(chatStop, "[DONE]")) },
	)
	for _, scope := range []struct{ provider, model string }{
		{"", "gpt-test"}, {"codex", "gpt-test"}, {"unknown", "gpt-test"}, {RouterName, "other-model"}, {RouterName, "gpt-test"},
	} {
		t.Run(scope.provider+"/"+scope.model, func(t *testing.T) {
			message := Message{
				Role: Assistant,
				Text: "answer",
				Replay: &Replay{
					Provider: scope.provider,
					Model:    scope.model,
					Items: []json.RawMessage{
						json.RawMessage(`{"reasoning_content":"private"}`),
					},
				},
			}
			body, err := c.body(Request{Messages: []Message{message}})
			if err != nil {
				t.Fatal(err)
			}
			want := scope.provider == RouterName && scope.model == c.Model()
			if strings.Contains(string(body), "private") != want {
				t.Errorf("request = %s", body)
			}
			wantSize := 0
			if want {
				wantSize = len(message.Replay.Items[0])
			}
			if got := c.ReplaySize(message); got != wantSize {
				t.Errorf("replay size = %d, want %d", got, wantSize)
			}
		})
	}
}

func TestChatImageBudgetPreservesLatestAndMissingNotes(t *testing.T) {
	c := newChat(
		t,
		func(w http.ResponseWriter, _ *http.Request) { writeSSE(w, sse(chatStop, "[DONE]")) },
	)
	var messages []Message
	for i := range 10 {
		messages = append(
			messages,
			Message{
				Role: User,
				Attachments: []Attachment{
					{Ref: fmt.Sprint(i), Name: fmt.Sprint(i), Mime: "image/png"},
				},
			},
		)
	}
	reads := 0
	body, err := c.body(Request{Messages: messages, Blob: func(ref string) ([]byte, error) {
		reads++
		if ref == "9" {
			return nil, errors.New("missing")
		}
		return []byte("image"), nil
	}})
	if err != nil {
		t.Fatal(err)
	}
	if reads != 8 || strings.Count(string(body), "data:image/png;") != 7 ||
		strings.Count(string(body), "was shown earlier") != 2 ||
		!strings.Contains(string(body), "no longer available") {
		t.Fatalf("reads=%d body=%s", reads, body)
	}
	if len(messages[0].Attachments) != 1 {
		t.Fatal("request projection changed history")
	}
}

func TestChatSingleAttemptDisablesNestedRetries(t *testing.T) {
	count := 0
	c := newChat(t, func(w http.ResponseWriter, _ *http.Request) {
		count++
		w.Header().Set("Retry-After", "0")
		w.WriteHeader(http.StatusServiceUnavailable)
	})
	_, err := c.Complete(t.Context(), Request{SingleAttempt: true}, nil)
	if err == nil || count != 1 || !Transient(err) {
		t.Fatalf("err=%v requests=%d", err, count)
	}
}
