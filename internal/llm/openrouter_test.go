package llm

import (
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"testing"
)

// openRouterChat is a Chat configured as the openrouter provider, against
// a fake API.
func openRouterChat(t *testing.T, handler http.HandlerFunc) *Chat {
	t.Helper()
	server := httptest.NewServer(handler)
	t.Cleanup(server.Close)
	chat, err := NewChat(ChatConfig{
		Name:    OpenRouterName,
		Model:   OpenRouterDefaultModel,
		URL:     server.URL + "/chat/completions",
		Key:     func() (string, error) { return "secret-key", nil },
		Version: "test",
		Auth:    OpenRouterAuth,
		Headers: OpenRouterHeaders,
	})
	if err != nil {
		t.Fatal(err)
	}
	return chat
}

// chunk is an OpenRouter stream chunk: it names the upstream provider,
// sends null content beside tool calls, and repeats the finish reason in
// the chunk that carries usage and cost.
func chunk(delta, finish, usage string) string {
	s := `{"id":"gen-1","object":"chat.completion.chunk","model":"z-ai/glm-5.3-flash","provider":"Upstream",` +
		`"choices":[{"index":0,"delta":` + delta + `,"finish_reason":` + finish + `,"native_finish_reason":` + finish + `}]`
	if usage != "" {
		s += `,"usage":` + usage
	}
	return s + "}"
}

func TestOpenRouterStreamsToolCallsWithUsageAndCost(t *testing.T) {
	var headers http.Header
	c := openRouterChat(t, func(w http.ResponseWriter, r *http.Request) {
		headers = r.Header
		w.Header().Set("Content-Type", "text/event-stream")
		_, _ = io.WriteString(w, ": OPENROUTER PROCESSING\n\n")
		writeSSE(w, sse(
			chunk(`{"role":"assistant","content":"","reasoning":"look first"}`, "null", ""),
			chunk(`{"role":"assistant","content":"Reading."}`, "null", ""),
			chunk(
				`{"content":null,"role":"assistant","tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"read_file","arguments":""}}]}`,
				"null",
				"",
			),
			chunk(
				`{"content":null,"role":"assistant","tool_calls":[{"index":0,"function":{"arguments":"{\"path\": \"a.txt\"}"}}]}`,
				"null",
				"",
			),
			chunk(`{"content":"","role":"assistant"}`, `"tool_calls"`, ""),
			chunk(
				`{"content":"","role":"assistant"}`,
				`"tool_calls"`,
				`{"prompt_tokens":164,"completion_tokens":14,"total_tokens":178,"cost":0.000014936,"is_byok":false,`+
					`"prompt_tokens_details":{"cached_tokens":100,"cache_write_tokens":0},`+
					`"completion_tokens_details":{"reasoning_tokens":3},"cost_details":{"upstream_inference_cost":0.000014936}}`,
			),
			"[DONE]",
		))
	})
	var seen recorder
	got, err := c.Complete(t.Context(), Request{}, &seen)
	if err != nil {
		t.Fatal(err)
	}
	if headers.Get("HTTP-Referer") != "https://github.com/cirocosta/ev" ||
		headers.Get("X-Title") != "ev" || headers.Get("Authorization") != "Bearer secret-key" {
		t.Errorf("headers = %v", headers)
	}
	want := Usage{
		InputTokens: 164, OutputTokens: 14, CachedInputTokens: 100, ReasoningTokens: 3,
		CostUSD: 0.000014936,
	}
	if got.Usage != want {
		t.Errorf("usage = %+v", got.Usage)
	}
	if seen.text.String() != "Reading." || seen.thinking != 1 || got.Message.Text != "Reading." {
		t.Errorf("text = %q, thinking = %d", seen.text.String(), seen.thinking)
	}
	calls := got.Message.ToolCalls
	if len(calls) != 1 || calls[0].ID != "call_1" || calls[0].Name != "read_file" ||
		string(calls[0].Arguments) != `{"path": "a.txt"}` {
		t.Errorf("calls = %+v", calls)
	}
	replay := got.Message.Replay
	if replay == nil || replay.Provider != OpenRouterName ||
		replay.Model != OpenRouterDefaultModel {
		t.Fatalf("replay = %+v", replay)
	}
	if c.ReplaySize(got.Message) == 0 {
		t.Error("openrouter replay is not sent back to openrouter")
	}
	router := &Chat{name: RouterName, model: OpenRouterDefaultModel}
	if router.ReplaySize(got.Message) != 0 {
		t.Error("openrouter replay crosses to the router")
	}
}

func TestOpenRouterErrors(t *testing.T) {
	for _, c := range []struct {
		status    int
		body      string
		want      []string
		attempts  int
		overflows bool
	}{
		{401, `{"error":{"message":"User not found.","code":401}}`, []string{"openrouter HTTP 401: User not found; check the key in openrouter-auth.json", "openrouter-auth.json", "OPENROUTER_API_KEY"}, 1, false},
		{402, `{"error":{"message":"Insufficient credits","code":402}}`, []string{"HTTP 402: Insufficient credits", "add credits"}, 1, false},
		{429, `{"error":{"message":"Rate limit exceeded","code":429}}`, []string{"HTTP 429: Rate limit exceeded", "rate limited"}, maxAttempts, false},
		{502, `{"error":{"message":"Provider returned error","code":502,"metadata":{"raw":"upstream"}}}`, []string{"HTTP 502: Provider returned error", "retry later"}, maxAttempts, false},
		{400, `{"error":{"message":"nope/nope is not a valid model ID","code":400}}`, []string{"HTTP 400: nope/nope is not a valid model ID"}, 1, false},
		{400, `{"error":{"message":"This endpoint's maximum context length is 1048576 tokens. However, you requested about 2000000 tokens.","code":400}}`, []string{"maximum context length"}, 1, true},
	} {
		t.Run(http.StatusText(c.status), func(t *testing.T) {
			attempts := 0
			chat := openRouterChat(t, func(w http.ResponseWriter, _ *http.Request) {
				attempts++
				w.Header().Set("Retry-After", "0")
				w.WriteHeader(c.status)
				_, _ = io.WriteString(w, c.body)
			})
			_, err := chat.Complete(t.Context(), Request{}, nil)
			if err == nil || attempts != c.attempts {
				t.Fatalf("err = %v, attempts = %d", err, attempts)
			}
			for _, part := range c.want {
				if !strings.Contains(err.Error(), part) {
					t.Errorf("%q lacks %q", err, part)
				}
			}
			if errors.Is(err, ErrContextLimit) != c.overflows {
				t.Errorf("context limit = %v", !c.overflows)
			}
		})
	}
	t.Run("http error never leaks the key", func(t *testing.T) {
		chat := openRouterChat(t, func(w http.ResponseWriter, _ *http.Request) {
			w.WriteHeader(http.StatusUnauthorized)
			_, _ = io.WriteString(w, `{"error":{"message":"Bearer secret-key is invalid"}}`)
		})
		_, err := chat.Complete(t.Context(), Request{SingleAttempt: true}, nil)
		if err == nil {
			t.Fatal("expected error")
		}
		if strings.Contains(err.Error(), "secret-key") {
			t.Fatalf("leaked key: %v", err)
		}
	})
	t.Run("mid-stream 429 retries before output", func(t *testing.T) {
		attempts := 0
		chat := openRouterChat(t, func(w http.ResponseWriter, _ *http.Request) {
			attempts++
			if attempts < 3 {
				writeSSE(w, sse(`{"error":{"code":429,"message":"Rate limit exceeded"}}`, "[DONE]"))
				return
			}
			w.Header().Set("Content-Type", "text/event-stream")
			writeSSE(w, sse(chunk(`{"role":"assistant","content":"done"}`, `"stop"`, ""), "[DONE]"))
		})
		resp, err := chat.Complete(t.Context(), Request{}, nil)
		if err != nil || attempts != 3 || resp.Message.Text != "done" {
			t.Fatalf("err = %v, attempts = %d, text = %q", err, attempts, resp.Message.Text)
		}
	})
	t.Run("mid-stream faults share the one retry budget", func(t *testing.T) {
		shortRetryBackoff(t)
		for _, c := range []struct {
			name     string
			events   []string
			single   bool
			attempts int
		}{
			{"exhausts", []string{`{"error":{"code":429,"message":"Rate limit exceeded"}}`}, false, maxAttempts},
			{"single attempt", []string{`{"error":{"code":503,"message":"overloaded"}}`}, true, 1},
			{"never after output", []string{
				chunk(`{"role":"assistant","content":"partial"}`, "null", ""),
				`{"error":{"code":502,"message":"upstream dropped"}}`,
			}, false, 1},
			{"never after a tool call starts", []string{
				chunk(`{"role":"assistant","tool_calls":[{"index":0,"id":"c1","type":"function","function":{"name":"shell","arguments":""}}]}`, "null", ""),
				`{"error":{"code":500,"message":"upstream dropped"}}`,
			}, false, 1},
		} {
			t.Run(c.name, func(t *testing.T) {
				attempts := 0
				chat := openRouterChat(t, func(w http.ResponseWriter, _ *http.Request) {
					attempts++
					writeSSE(w, sse(append(slices.Clone(c.events), "[DONE]")...))
				})
				_, err := chat.Complete(t.Context(), Request{SingleAttempt: c.single}, nil)
				if err == nil || attempts != c.attempts {
					t.Fatalf("err = %v, attempts = %d, want %d", err, attempts, c.attempts)
				}
			})
		}
	})
	t.Run("mid-stream error never leaks the key", func(t *testing.T) {
		chat := openRouterChat(t, func(w http.ResponseWriter, _ *http.Request) {
			writeSSE(
				w,
				sse(
					`{"error":{"code":502,"message":"Bearer secret-key rejected upstream"}}`,
					"[DONE]",
				),
			)
		})
		_, err := chat.Complete(t.Context(), Request{SingleAttempt: true}, nil)
		if err == nil || strings.Contains(err.Error(), "secret-key") {
			t.Fatalf("err = %v", err)
		}
	})
	t.Run("stream error", func(t *testing.T) {
		chat := openRouterChat(t, func(w http.ResponseWriter, _ *http.Request) {
			writeSSE(w, sse(`{"error":{"code":502,"message":"upstream dropped"}}`, "[DONE]"))
		})
		_, err := chat.Complete(t.Context(), Request{SingleAttempt: true}, nil)
		if err == nil || !strings.Contains(err.Error(), "openrouter 502: upstream dropped") {
			t.Fatal(err)
		}
	})
}

func TestOpenRouterModels(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/models" || r.Header.Get("Authorization") != "" {
			http.Error(w, "unexpected", http.StatusBadRequest)
			return
		}
		_ = json.NewEncoder(w).Encode(map[string]any{"data": []any{
			map[string]any{
				"id":             "z-ai/glm-5.3-flash",
				"context_length": 1048576,
				"architecture": map[string]any{
					"input_modalities": []string{"text", "image", "video"},
				},
			},
			map[string]any{
				"id":             "z-ai/glm-5.3",
				"context_length": 1000000,
				"architecture":   map[string]any{"input_modalities": []string{"text"}},
			},
		}})
	}))
	t.Cleanup(server.Close)
	models, err := OpenRouterModels(t.Context(), server.URL, "test")
	if err != nil {
		t.Fatal(err)
	}
	want := []ModelInfo{{"z-ai/glm-5.3-flash", 1048576, true}, {"z-ai/glm-5.3", 1000000, false}}
	if len(models) != 2 || models[0] != want[0] || models[1] != want[1] {
		t.Fatalf("models = %+v", models)
	}
	if _, err := OpenRouterModels(t.Context(), server.URL+"/nope", "test"); err == nil {
		t.Fatal("accepted a failed listing")
	}
}
