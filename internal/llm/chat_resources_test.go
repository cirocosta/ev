package llm

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"strings"
	"testing"
)

type chatResourceTransport func(*http.Request) (*http.Response, error)

func (f chatResourceTransport) RoundTrip(r *http.Request) (*http.Response, error) { return f(r) }

type chatResourceBody struct {
	io.Reader
	closes int
}

func (b *chatResourceBody) Close() error { b.closes++; return nil }

type chatCancelReader struct{ ctx context.Context }

func (r chatCancelReader) Read([]byte) (int, error) {
	<-r.ctx.Done()
	return 0, r.ctx.Err()
}

func TestChatResponseBodyClosed(t *testing.T) {
	for _, tc := range []struct {
		name      string
		status    int
		data      string
		cancel    bool
		wantError bool
	}{
		{name: "success", status: 200, data: sse(chatStop, "[DONE]")},
		{name: "malformed SSE", status: 200, data: sse("{invalid"), wantError: true},
		{name: "rejected status", status: 401, data: `{"error":{"message":"denied"}}`, wantError: true},
		{name: "cancellation", status: 200, cancel: true, wantError: true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			c, err := NewChat(
				ChatConfig{
					Name:  RouterName,
					Model: "test",
					URL:   "https://example.invalid/chat",
					Key:   func() (string, error) { return "key", nil },
				},
			)
			if err != nil {
				t.Fatal(err)
			}
			ctx, cancel := context.WithCancel(t.Context())
			defer cancel()
			body := &chatResourceBody{Reader: strings.NewReader(tc.data)}
			requests := 0
			c.client.Transport = chatResourceTransport(
				func(r *http.Request) (*http.Response, error) {
					requests++
					if tc.cancel {
						body.Reader = chatCancelReader{ctx: r.Context()}
						cancel()
					}
					return &http.Response{
						StatusCode: tc.status,
						Header:     http.Header{"Content-Type": []string{"text/event-stream"}},
						Body:       body,
						Request:    r,
					}, nil
				},
			)
			_, err = c.Complete(ctx, Request{}, nil)
			if (err != nil) != tc.wantError {
				t.Fatalf("error = %v, want error %v", err, tc.wantError)
			}
			if tc.cancel && !errors.Is(err, context.Canceled) {
				t.Fatalf("error = %v, want context canceled", err)
			}
			if body.closes != 1 || requests != 1 {
				t.Fatalf("closes = %d, requests = %d", body.closes, requests)
			}
		})
	}
}

func TestChatConstructorValidation(t *testing.T) {
	valid := ChatConfig{
		Name:  RouterName,
		Model: "test",
		URL:   "https://example.invalid/chat",
		Key:   func() (string, error) { return "key", nil },
	}
	for _, endpoint := range []string{"", "/chat", "ftp://example.invalid/chat", "https://user:pass@example.invalid/chat", "https://example.invalid/chat?token=secret", "https://example.invalid/chat?", "https://example.invalid/chat#fragment", "http://["} {
		t.Run(endpoint, func(t *testing.T) {
			config := valid
			config.URL = endpoint
			if _, err := NewChat(config); err == nil {
				t.Fatal("accepted invalid endpoint")
			}
		})
	}
	for _, field := range []string{"name", "model", "key"} {
		t.Run(field, func(t *testing.T) {
			config := valid
			switch field {
			case "name":
				config.Name = ""
			case "model":
				config.Model = ""
			default:
				config.Key = nil
			}
			if _, err := NewChat(config); err == nil {
				t.Fatal("accepted missing required configuration")
			}
		})
	}
	c, err := NewChat(valid)
	if err != nil {
		t.Fatal(err)
	}
	if c.client == nil || c.client.Transport == nil || c.client.CheckRedirect == nil {
		t.Fatal("client lacks explicit transport or redirect policy")
	}
	if err := c.client.CheckRedirect(
		&http.Request{},
		nil,
	); !errors.Is(
		err,
		http.ErrUseLastResponse,
	) {
		t.Fatalf("redirect policy = %v", err)
	}
}

func TestChatAccumulatedLimitsHideCalls(t *testing.T) {
	for _, kind := range []string{"reasoning", "arguments", "name"} {
		t.Run(kind, func(t *testing.T) {
			s := chatStream{stream: nopStream{}, calls: make(map[int]*chatCallState)}
			index := 0
			call := chatCallDelta{
				Index:    &index,
				ID:       "call",
				Function: chatFunction{Name: "shell", Arguments: "{}"},
			}
			if err := s.consumeDelta(chatDelta{Calls: []chatCallDelta{call}}); err != nil {
				t.Fatal(err)
			}
			var first, overflow chatDelta
			switch kind {
			case "reasoning":
				first.Reasoning = strings.Repeat("r", 2<<20)
				first.ReasoningContent = strings.Repeat("c", 2<<20)
				overflow.ReasoningContent = "x"
			case "arguments":
				first.Calls = []chatCallDelta{
					{
						Index:    &index,
						Function: chatFunction{Arguments: strings.Repeat(" ", (4<<20)-2)},
					},
				}
				overflow.Calls = []chatCallDelta{
					{Index: &index, Function: chatFunction{Arguments: "x"}},
				}
			case "name":
				first.Calls = []chatCallDelta{
					{
						Index:    &index,
						Function: chatFunction{Name: strings.Repeat("n", 1024-len("shell"))},
					},
				}
				overflow.Calls = []chatCallDelta{{Index: &index, Function: chatFunction{Name: "x"}}}
			}
			if err := s.consumeDelta(first); err != nil {
				t.Fatalf("at limit: %v", err)
			}
			if err := s.consumeDelta(
				overflow,
			); err == nil ||
				!strings.Contains(err.Error(), "byte limit") {
				t.Fatalf("over limit: %v", err)
			}
			if got := s.response(); len(got.Message.ToolCalls) != 0 || got.Message.Replay != nil {
				t.Fatal("failed stream exposed calls or replay")
			}
		})
	}
}

func TestChatUnsupportedDeltasHideCalls(t *testing.T) {
	for _, field := range []string{"function_call", "audio"} {
		t.Run(field, func(t *testing.T) {
			s := chatStream{stream: nopStream{}, calls: make(map[int]*chatCallState)}
			call := `{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call","function":{"name":"shell","arguments":"{}"}}]}}]}`
			if _, err := s.consume([]byte(call)); err != nil {
				t.Fatal(err)
			}
			data, _ := json.Marshal(
				map[string]any{
					"choices": []any{
						map[string]any{
							"index": 0,
							"delta": map[string]any{field: map[string]any{}},
						},
					},
				},
			)
			if _, err := s.consume(
				data,
			); err == nil ||
				!strings.Contains(err.Error(), "unsupported") {
				t.Fatalf("error = %v", err)
			}
			if got := s.response(); len(got.Message.ToolCalls) != 0 {
				t.Fatal("failed stream exposed calls")
			}
		})
	}
}
