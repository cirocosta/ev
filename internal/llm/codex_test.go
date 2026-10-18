package llm

import (
	"bytes"
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

func jwt(t *testing.T, expires time.Time, account string) string {
	t.Helper()
	claims, err := json.Marshal(map[string]any{
		"exp":                         expires.Unix(),
		"https://api.openai.com/auth": map[string]string{"chatgpt_account_id": account},
	})
	if err != nil {
		t.Fatal(err)
	}
	return "e30." + base64.RawURLEncoding.EncodeToString(claims) + ".sig"
}

func writeOwned(t *testing.T, home string, token codexToken) {
	t.Helper()
	data, err := json.Marshal(token)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(home, "codex-auth.json"), data, 0o600); err != nil {
		t.Fatal(err)
	}
}

// privateDir returns an owner-only temporary directory, as gx state requires.
func privateDir(t *testing.T) string {
	t.Helper()
	dir := t.TempDir()
	if err := os.Chmod(dir, 0o700); err != nil {
		t.Fatal(err)
	}
	return dir
}

func ownedHome(t *testing.T, access string) string {
	t.Helper()
	home := privateDir(t)
	writeOwned(t, home, codexToken{
		AccessToken:  access,
		RefreshToken: "refresh-1",
		AccountID:    "acct-owned",
		ExpiresAt:    time.Now().Add(time.Hour),
	})
	return home
}

func sse(events ...string) string {
	var out strings.Builder
	for _, event := range events {
		fmt.Fprintf(&out, "data: %s\n\n", event)
	}
	return out.String()
}

const completed = `{"type":"response.completed","response":{"output":[],` +
	`"usage":{"input_tokens":3,"output_tokens":4}}}`

func writeSSE(w http.ResponseWriter, body string) {
	w.Header().Set("Content-Type", "text/event-stream")
	_, _ = io.WriteString(w, body)
}

func newCodex(t *testing.T, home, codexHome, url string) *Codex {
	t.Helper()
	codex, err := NewCodex(CodexConfig{
		Model:     "gpt-test",
		Effort:    "high",
		Home:      home,
		CodexHome: codexHome,
		Version:   "1.2.3",
		URL:       url,
		TokenURL:  url + "/token",
	})
	if err != nil {
		t.Fatal(err)
	}
	return codex
}

type recorder struct {
	text     strings.Builder
	thinking int
}

func (r *recorder) Text(delta string) { r.text.WriteString(delta) }
func (r *recorder) Thinking()         { r.thinking++ }

func TestCodexRequestShape(t *testing.T) {
	var headers http.Header
	var body map[string]any
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		headers = r.Header.Clone()
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			t.Error(err)
		}
		writeSSE(w, sse(completed))
	}))
	defer server.Close()
	codex := newCodex(t, ownedHome(t, "tok-1"), "", server.URL)
	_, err := codex.Complete(context.Background(), Request{
		Session:      "sess-1",
		Instructions: "be brief",
		Messages: []Message{
			{Role: User, Text: "hi"},
			{
				Role: Assistant,
				Text: "calling",
				ToolCalls: []ToolCall{
					{ID: "c1", Name: "read", Arguments: json.RawMessage(`{"p":1}`)},
				},
				Replay: &Replay{
					Model: "gpt-test",
					Items: []json.RawMessage{json.RawMessage(`{"type":"reasoning","id":"r1"}`)},
				},
			},
			{Role: Tool, ToolCallID: "c1", Text: "result"},
			{
				Role: Assistant, Text: "done",
				Replay: &Replay{
					Model: "other",
					Items: []json.RawMessage{json.RawMessage(`{"type":"reasoning","id":"r2"}`)},
				},
			},
		},
		Tools: []ToolSpec{{Name: "read", Description: "reads", Parameters: json.RawMessage(`{}`)}},
	}, nil)
	if err != nil {
		t.Fatal(err)
	}
	for name, want := range map[string]string{
		"Authorization":      "Bearer tok-1",
		"Accept":             "text/event-stream",
		"Content-Type":       "application/json",
		"User-Agent":         "cirocosta/gx/1.2.3",
		"Openai-Beta":        "responses=experimental",
		"Originator":         "gx",
		"Chatgpt-Account-Id": "acct-owned",
		"Session-Id":         "sess-1",
	} {
		if got := headers.Get(name); got != want {
			t.Errorf("header %s = %q, want %q", name, got, want)
		}
	}
	want := `{
		"model": "gpt-test",
		"instructions": "be brief",
		"input": [
			{"type":"message","role":"user","content":[{"type":"input_text","text":"hi"}]},
			{"type":"reasoning","id":"r1"},
			{"type":"message","role":"assistant","content":[{"type":"output_text","text":"calling"}]},
			{"type":"function_call","call_id":"c1","name":"read","arguments":"{\"p\":1}"},
			{"type":"function_call_output","call_id":"c1","output":"result"},
			{"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}
		],
		"tools": [{"type":"function","name":"read","description":"reads","parameters":{},"strict":false}],
		"store": false,
		"stream": true,
		"parallel_tool_calls": true,
		"include": ["reasoning.encrypted_content"],
		"reasoning": {"effort":"high","summary":"auto"}
	}`
	assertJSON(t, body, want)
}

func assertJSON(t *testing.T, got any, want string) {
	t.Helper()
	var expected any
	if err := json.Unmarshal([]byte(want), &expected); err != nil {
		t.Fatal(err)
	}
	gotJSON, _ := json.Marshal(got)
	wantJSON, _ := json.Marshal(expected)
	if !bytes.Equal(gotJSON, wantJSON) {
		t.Errorf("json mismatch\n got: %s\nwant: %s", gotJSON, wantJSON)
	}
}

func TestCodexStreaming(t *testing.T) {
	reasoning := `{"type":"reasoning","id":"r1","encrypted_content":"enc"}`
	call := `{"type":"function_call","call_id":"c1","name":"read","arguments":""}`
	events := sse(
		`{"type":"response.created"}`,
		`{"type":"response.output_item.added","output_index":0,"item":`+reasoning+`}`,
		`{"type":"response.reasoning_summary_text.delta","delta":"x"}`,
		`{"type":"response.output_item.done","output_index":0,"item":`+reasoning+`}`,
		`{"type":"response.output_text.delta","output_index":1,"delta":"Hel"}`,
		`{"type":"response.output_text.delta","output_index":1,"delta":"lo"}`,
		`{"type":"response.output_item.added","output_index":2,"item":`+call+`}`,
		`{"type":"response.function_call_arguments.delta","output_index":2,"delta":"{\"p\""}`,
		`{"type":"response.function_call_arguments.done","output_index":2,"arguments":"{\"p\":1}"}`,
		`{"type":"response.completed","response":{"output":[`+reasoning+`,`+
			`{"type":"message","content":[{"type":"output_text","text":"Hello"}]},`+
			`{"type":"function_call","call_id":"c1","name":"read","arguments":"{\"p\":1}"}],`+
			`"usage":{"input_tokens":10,"output_tokens":5}}}`,
	)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		writeSSE(w, events)
	}))
	defer server.Close()
	var stream recorder
	response, err := newCodex(t, ownedHome(t, "tok"), "", server.URL).
		Complete(context.Background(), Request{}, &stream)
	if err != nil {
		t.Fatal(err)
	}
	if stream.text.String() != "Hello" || stream.thinking != 1 {
		t.Errorf("stream = %q, thinking %d", stream.text.String(), stream.thinking)
	}
	message := response.Message
	if message.Role != Assistant || message.Text != "Hello" {
		t.Errorf("message = %+v", message)
	}
	if len(message.ToolCalls) != 1 || message.ToolCalls[0].ID != "c1" ||
		string(message.ToolCalls[0].Arguments) != `{"p":1}` {
		t.Errorf("tool calls = %+v", message.ToolCalls)
	}
	if message.Replay == nil || message.Replay.Model != "gpt-test" ||
		len(message.Replay.Items) != 1 || string(message.Replay.Items[0]) != reasoning {
		t.Errorf("replay = %+v", message.Replay)
	}
	if response.Usage != (Usage{InputTokens: 10, OutputTokens: 5}) {
		t.Errorf("usage = %+v", response.Usage)
	}
}

func TestCodexRefreshesOwnedTokenOn401(t *testing.T) {
	home := ownedHome(t, "old")
	fresh := jwt(t, time.Now().Add(time.Hour), "acct-new")
	var mu sync.Mutex
	var form map[string]string
	var auths []string
	mux := http.NewServeMux()
	mux.HandleFunc("/token", func(w http.ResponseWriter, r *http.Request) {
		if err := r.ParseForm(); err != nil {
			t.Error(err)
		}
		mu.Lock()
		form = map[string]string{
			"client_id":     r.PostForm.Get("client_id"),
			"grant_type":    r.PostForm.Get("grant_type"),
			"refresh_token": r.PostForm.Get("refresh_token"),
		}
		mu.Unlock()
		_ = json.NewEncoder(w).Encode(map[string]any{
			"access_token":  fresh,
			"refresh_token": "refresh-2",
			"expires_in":    3600,
		})
	})
	mux.HandleFunc("/", func(w http.ResponseWriter, r *http.Request) {
		mu.Lock()
		auths = append(auths, r.Header.Get("Authorization"))
		mu.Unlock()
		if r.Header.Get("Authorization") != "Bearer "+fresh {
			w.WriteHeader(http.StatusUnauthorized)
			return
		}
		writeSSE(w, sse(completed))
	})
	server := httptest.NewServer(mux)
	defer server.Close()
	if _, err := newCodex(t, home, "", server.URL).
		Complete(context.Background(), Request{}, nil); err != nil {
		t.Fatal(err)
	}
	if len(auths) != 2 || auths[0] != "Bearer old" {
		t.Errorf("authorizations = %q", auths)
	}
	if form["client_id"] != codexClientID || form["grant_type"] != "refresh_token" ||
		form["refresh_token"] != "refresh-1" {
		t.Errorf("form = %v", form)
	}
	path := filepath.Join(home, "codex-auth.json")
	info, err := os.Stat(path)
	if err != nil || info.Mode().Perm() != 0o600 {
		t.Fatalf("auth file %v, %v", info, err)
	}
	var saved codexToken
	data, _ := os.ReadFile(path)
	if err := json.Unmarshal(data, &saved); err != nil {
		t.Fatal(err)
	}
	if saved.AccessToken != fresh || saved.RefreshToken != "refresh-2" ||
		saved.AccountID != "acct-new" || !saved.fresh() {
		t.Errorf("saved = %+v", saved)
	}
}

func TestCodexFallbackAuthIsReadOnly(t *testing.T) {
	codexHome := t.TempDir()
	access := jwt(t, time.Now().Add(time.Hour), "acct-claim")
	path := filepath.Join(codexHome, "auth.json")
	original := []byte(`{"tokens":{"access_token":"` + access + `","refresh_token":"r"}}`)
	if err := os.WriteFile(path, original, 0o600); err != nil {
		t.Fatal(err)
	}
	before, _ := os.Stat(path)
	var reject atomic.Bool
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Chatgpt-Account-Id") != "acct-claim" {
			t.Errorf("account = %q", r.Header.Get("Chatgpt-Account-Id"))
		}
		if reject.Load() {
			w.WriteHeader(http.StatusUnauthorized)
			return
		}
		writeSSE(w, sse(completed))
	}))
	defer server.Close()
	codex := newCodex(t, t.TempDir(), codexHome, server.URL)
	if _, err := codex.Complete(context.Background(), Request{}, nil); err != nil {
		t.Fatal(err)
	}
	reject.Store(true)
	_, err := codex.Complete(context.Background(), Request{}, nil)
	if err == nil || !strings.Contains(err.Error(), "expired or rejected Codex CLI login") {
		t.Fatalf("err = %v", err)
	}
	after, _ := os.Stat(path)
	data, _ := os.ReadFile(path)
	if !bytes.Equal(data, original) || !after.ModTime().Equal(before.ModTime()) {
		t.Error("codex auth.json was modified")
	}
	entries, _ := os.ReadDir(codexHome)
	if len(entries) != 1 {
		t.Errorf("codex home has %d entries", len(entries))
	}
}

func TestCodexLoggedOutDisablesFallback(t *testing.T) {
	home := privateDir(t)
	path := filepath.Join(home, "codex-auth.json")
	if err := os.WriteFile(path, []byte(`{"logged_out":true}`), 0o600); err != nil {
		t.Fatal(err)
	}
	codex := newCodex(t, home, t.TempDir(), "http://127.0.0.1:1")
	_, err := codex.Complete(context.Background(), Request{}, nil)
	if err == nil || !strings.Contains(err.Error(), "logged out") {
		t.Fatalf("err = %v", err)
	}
}

func TestCodexErrors(t *testing.T) {
	tests := []struct {
		name    string
		status  int
		body    string
		context bool
		message string
	}{
		{
			name:    "http context limit",
			status:  http.StatusBadRequest,
			body:    `{"error":{"code":"context_length_exceeded","message":"too long"}}`,
			context: true,
			message: "codex HTTP 400: too long",
		},
		{
			name:    "http masks token",
			status:  http.StatusForbidden,
			body:    `{"error":{"code":"denied","message":"bad token tok-secret"}}`,
			message: "codex HTTP 403: bad token [redacted]",
		},
		{
			name:   "stream failed",
			status: http.StatusOK,
			body: sse(`{"type":"response.failed","response":{"error":` +
				`{"code":"context_window_exceeded","message":"full"}}}`),
			context: true,
			message: "codex context_window_exceeded: full",
		},
		{
			name:    "stream error",
			status:  http.StatusOK,
			body:    sse(`{"type":"error","code":"invalid","message":"nope"}`),
			message: "codex invalid: nope",
		},
		{
			name:   "incomplete",
			status: http.StatusOK,
			body: sse(`{"type":"response.incomplete","response":` +
				`{"incomplete_details":{"reason":"max_output_tokens"}}}`),
			message: "codex response incomplete: max_output_tokens",
		},
		{
			name:    "truncated",
			status:  http.StatusOK,
			body:    sse(`{"type":"response.created"}`),
			message: "unexpected EOF",
		},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			server := httptest.NewServer(
				http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
					w.Header().Set("Content-Type", "text/event-stream")
					w.WriteHeader(test.status)
					_, _ = io.WriteString(w, test.body)
				}),
			)
			defer server.Close()
			_, err := newCodex(t, ownedHome(t, "tok-secret"), "", server.URL).
				Complete(context.Background(), Request{}, nil)
			if err == nil || err.Error() != test.message {
				t.Fatalf("err = %v, want %q", err, test.message)
			}
			if errors.Is(err, ErrContextLimit) != test.context {
				t.Errorf("context limit = %v", !test.context)
			}
		})
	}
}

func TestCodexRetries(t *testing.T) {
	var calls atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		switch calls.Add(1) {
		case 1:
			w.Header().Set("Retry-After", "0")
			w.WriteHeader(http.StatusServiceUnavailable)
		case 2:
			writeSSE(w, sse(`{"type":"response.created"}`,
				`{"type":"response.failed","response":{"error":`+
					`{"code":"server_is_overloaded","message":"busy"}}}`))
		default:
			writeSSE(w, sse(`{"type":"response.output_text.delta","delta":"ok"}`, completed))
		}
	}))
	defer server.Close()
	response, err := newCodex(t, ownedHome(t, "tok"), "", server.URL).
		Complete(context.Background(), Request{}, nil)
	if err != nil {
		t.Fatal(err)
	}
	if calls.Load() != 3 || response.Message.Text != "ok" {
		t.Errorf("calls = %d, text = %q", calls.Load(), response.Message.Text)
	}
}

func TestNewCodexRejectsRemoteOverride(t *testing.T) {
	_, err := NewCodex(CodexConfig{Model: "m", URL: "https://example.com/responses"})
	if err == nil {
		t.Fatal("expected error")
	}
}
