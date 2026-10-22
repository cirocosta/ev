package llm

import (
	"bytes"
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"
)

// privateDir returns an owner-only temporary directory, as ev state requires.
func privateDir(t *testing.T) string {
	t.Helper()
	dir := t.TempDir()
	if err := os.Chmod(dir, 0o700); err != nil {
		t.Fatal(err)
	}
	return dir
}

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

const completed = `{"type":"response.completed","response":{` +
	`"usage":{"input_tokens":3,"output_tokens":4}}}`

func writeSSE(w http.ResponseWriter, body string) {
	w.Header().Set("Content-Type", "text/event-stream")
	_, _ = io.WriteString(w, body)
}

// fakeOpenAI serves the production endpoints in process. a nil handler
// fails the request as a refused dial.
type fakeOpenAI struct {
	responses http.HandlerFunc
	token     http.HandlerFunc
}

func (f fakeOpenAI) RoundTrip(r *http.Request) (*http.Response, error) {
	handlers := map[string]http.HandlerFunc{codexURL: f.responses, codexTokenURL: f.token}
	handler, found := handlers[r.URL.String()]
	if !found {
		return nil, fmt.Errorf("unexpected request to %s", r.URL)
	}
	if handler == nil {
		return nil, &net.OpError{Op: "dial", Net: "tcp", Err: syscall.ECONNREFUSED}
	}
	recorder := httptest.NewRecorder()
	handler(recorder, r)
	return recorder.Result(), nil
}

func newCodex(t *testing.T, home, codexHome string, transport http.RoundTripper) *Codex {
	t.Helper()
	codex, err := NewCodex(CodexConfig{
		Model:     "gpt-test",
		Effort:    "high",
		Home:      home,
		CodexHome: codexHome,
		Version:   "1.2.3",
	})
	if err != nil {
		t.Fatal(err)
	}
	codex.client.Transport = transport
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
	codex := newCodex(
		t,
		ownedHome(t, "tok-1"),
		"",
		fakeOpenAI{responses: func(w http.ResponseWriter, r *http.Request) {
			headers = r.Header.Clone()
			if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
				t.Error(err)
			}
			writeSSE(w, sse(completed))
		}},
	)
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
		"User-Agent":         "cirocosta/ev/1.2.3",
		"Openai-Beta":        "responses=experimental",
		"Originator":         "ev",
		"Chatgpt-Account-Id": "acct-owned",
		"Session-Id":         "sess-1",
	} {
		if got := headers.Get(name); got != want {
			t.Errorf("header %s = %q, want %q", name, got, want)
		}
	}
	want := `{
		"model": "gpt-test",
		"prompt_cache_key": "sess-1",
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
			`"usage":{"input_tokens":10,"output_tokens":5,`+
			`"input_tokens_details":{"cached_tokens":6},`+
			`"output_tokens_details":{"reasoning_tokens":2}}}}`,
	)
	var stream recorder
	response, err := newCodex(t, ownedHome(t, "tok"), "", fakeOpenAI{
		responses: func(w http.ResponseWriter, _ *http.Request) { writeSSE(w, events) },
	}).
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
		message.Replay.Provider != codexOutputReplay || len(message.Replay.Items) != 3 || string(message.Replay.Items[0]) != reasoning {
		t.Errorf("replay = %+v", message.Replay)
	}
	want := Usage{InputTokens: 10, OutputTokens: 5, CachedInputTokens: 6, ReasoningTokens: 2}
	if response.Usage != want {
		t.Errorf("usage = %+v", response.Usage)
	}
	if response.Stats.FirstOutput <= 0 || response.Stats.Retries != 0 {
		t.Errorf("stats = %+v", response.Stats)
	}
}

func TestCodexRefreshesOwnedTokenOn401(t *testing.T) {
	home := ownedHome(t, "old")
	fresh := jwt(t, time.Now().Add(time.Hour), "acct-new")
	var form map[string]string
	var auths []string
	fake := fakeOpenAI{
		token: func(w http.ResponseWriter, r *http.Request) {
			if err := r.ParseForm(); err != nil {
				t.Error(err)
			}
			form = map[string]string{
				"client_id":     r.PostForm.Get("client_id"),
				"grant_type":    r.PostForm.Get("grant_type"),
				"refresh_token": r.PostForm.Get("refresh_token"),
			}
			_ = json.NewEncoder(w).Encode(map[string]any{
				"access_token":  fresh,
				"refresh_token": "refresh-2",
				"expires_in":    3600,
			})
		},
		responses: func(w http.ResponseWriter, r *http.Request) {
			auths = append(auths, r.Header.Get("Authorization"))
			if r.Header.Get("Authorization") != "Bearer "+fresh {
				w.WriteHeader(http.StatusUnauthorized)
				return
			}
			writeSSE(w, sse(completed))
		},
	}
	if _, err := newCodex(t, home, "", fake).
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
	var reject bool
	codex := newCodex(
		t,
		t.TempDir(),
		codexHome,
		fakeOpenAI{responses: func(w http.ResponseWriter, r *http.Request) {
			if r.Header.Get("Chatgpt-Account-Id") != "acct-claim" {
				t.Errorf("account = %q", r.Header.Get("Chatgpt-Account-Id"))
			}
			if reject {
				w.WriteHeader(http.StatusUnauthorized)
				return
			}
			writeSSE(w, sse(completed))
		}},
	)
	if _, err := codex.Complete(context.Background(), Request{}, nil); err != nil {
		t.Fatal(err)
	}
	reject = true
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
	codex := newCodex(t, home, t.TempDir(), fakeOpenAI{})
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
			name:    "http forbidden",
			status:  http.StatusForbidden,
			body:    `{"error":{"code":"denied","message":"no access"}}`,
			message: "codex HTTP 403: no access",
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
			fake := fakeOpenAI{responses: func(w http.ResponseWriter, _ *http.Request) {
				w.Header().Set("Content-Type", "text/event-stream")
				w.WriteHeader(test.status)
				_, _ = io.WriteString(w, test.body)
			}}
			_, err := newCodex(t, ownedHome(t, "tok"), "", fake).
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
	defer func(old time.Duration) { retryBackoff = old }(retryBackoff)
	retryBackoff = time.Millisecond
	reply := func(status int, body string) http.HandlerFunc {
		return func(w http.ResponseWriter, _ *http.Request) {
			w.Header().Set("Content-Type", "text/event-stream")
			w.Header().Set("Retry-After", "0")
			w.WriteHeader(status)
			_, _ = io.WriteString(w, body)
		}
	}
	overloadedEvent := `{"type":"response.failed","response":{"error":` +
		`{"code":"server_is_overloaded","message":"busy"}}}`
	delta := `{"type":"response.output_text.delta","delta":"ok"}`
	unavailable := reply(http.StatusServiceUnavailable, "")
	badGateway := reply(http.StatusBadGateway, "")
	overloaded := reply(http.StatusOK, sse(`{"type":"response.created"}`, overloadedEvent))
	ok := reply(http.StatusOK, sse(delta, completed))
	// a nil step refuses the dial.
	tests := []struct {
		name  string
		steps []http.HandlerFunc
		err   string
	}{
		{name: "status then overload", steps: []http.HandlerFunc{unavailable, overloaded, ok}},
		{name: "dial refused", steps: []http.HandlerFunc{nil, ok}},
		{name: "first attempt", steps: []http.HandlerFunc{ok}},
		{
			name:  "output observed",
			steps: []http.HandlerFunc{reply(http.StatusOK, sse(delta, overloadedEvent))},
			err:   "codex server_is_overloaded: busy",
		},
		{
			name:  "attempts exhausted",
			steps: []http.HandlerFunc{badGateway, badGateway, badGateway, badGateway, badGateway},
			err:   "codex HTTP 502: Bad Gateway",
		},
	}
	for _, test := range tests {
		t.Run(test.name, func(t *testing.T) {
			calls := 0
			transport := roundTripFunc(func(r *http.Request) (*http.Response, error) {
				if calls == len(test.steps) {
					t.Fatalf("unexpected attempt %d", calls+1)
				}
				calls++
				return fakeOpenAI{responses: test.steps[calls-1]}.RoundTrip(r)
			})
			response, err := newCodex(t, ownedHome(t, "tok"), "", transport).
				Complete(context.Background(), Request{}, nil)
			if test.err == "" && (err != nil || response.Message.Text != "ok") {
				t.Fatalf("response = %+v, %v", response, err)
			}
			if test.err != "" && (err == nil || err.Error() != test.err) {
				t.Fatalf("err = %v, want %q", err, test.err)
			}
			if calls != len(test.steps) {
				t.Errorf("calls = %d, want %d", calls, len(test.steps))
			}
			if test.err == "" && response.Stats.Retries != calls-1 {
				t.Errorf("retries = %d after %d calls", response.Stats.Retries, calls)
			}
		})
	}
}

type roundTripFunc func(*http.Request) (*http.Response, error)

func (f roundTripFunc) RoundTrip(r *http.Request) (*http.Response, error) { return f(r) }

// TestCodexSendsAttachmentsAsImages checks that a user message's images
// go as input_image data URLs after its text, and that an image whose
// bytes are gone becomes a note rather than a failed request.
func TestCodexSendsAttachmentsAsImages(t *testing.T) {
	codex := newCodex(t, ownedHome(t, "tok-1"), "", nil)
	blob := func(ref string) ([]byte, error) {
		if ref == "gone" {
			return nil, errors.New("missing")
		}
		return []byte("PNG!"), nil
	}
	body, err := codex.body(Request{
		Messages: []Message{{Role: User, Text: "look", Attachments: []Attachment{
			{Ref: "a1", Name: "Screenshot 1", Mime: "image/png"},
			{Ref: "gone", Name: "old.png", Mime: "image/png"},
		}}},
		Blob: blob,
	})
	if err != nil {
		t.Fatal(err)
	}
	var got map[string]any
	if err := json.Unmarshal(body, &got); err != nil {
		t.Fatal(err)
	}
	assertJSON(t, got["input"], `[{"type":"message","role":"user","content":[
		{"type":"input_text","text":"look"},
		{"type":"input_image","image_url":"data:image/png;base64,UE5HIQ=="},
		{"type":"input_text","text":"[image \"old.png\" is no longer available: missing]"}
	]}]`)
}

// TestCodexSendsOnlyTheLatestImages keeps long sessions' requests small:
// older images go as notes.
func TestCodexSendsOnlyTheLatestImages(t *testing.T) {
	codex := newCodex(t, ownedHome(t, "tok-1"), "", nil)
	var messages []Message
	for i := range maxImages + 2 {
		messages = append(messages, Message{Role: User, Attachments: []Attachment{
			{Ref: fmt.Sprint(i), Name: fmt.Sprintf("shot %d", i), Mime: "image/png"},
		}})
	}
	body, err := codex.body(Request{
		Messages: messages,
		Blob:     func(string) ([]byte, error) { return []byte("x"), nil },
	})
	if err != nil {
		t.Fatal(err)
	}
	if got := strings.Count(string(body), `"input_image"`); got != maxImages {
		t.Fatalf("%d images sent, want %d", got, maxImages)
	}
	if !strings.Contains(string(body), `[image \"shot 1\" was shown earlier`) {
		t.Fatalf("no note for an older image: %s", body)
	}
}

// TestCodexArgumentDeltas joins a call's argument deltas when nothing
// sends them whole.
func TestCodexArgumentDeltas(t *testing.T) {
	s := codexStream{stream: &recorder{}, items: make(map[int]responseItem)}
	for _, e := range []string{
		`{"type":"response.output_item.added","output_index":0,` +
			`"item":{"type":"function_call","call_id":"c1","name":"read","arguments":"{"}}`,
		`{"type":"response.function_call_arguments.delta","output_index":0,"delta":"\"p\""}`,
		`{"type":"response.function_call_arguments.delta","output_index":0,"delta":":1}"}`,
	} {
		if _, err := s.consume([]byte(e)); err != nil {
			t.Fatal(err)
		}
	}
	calls := s.response().Message.ToolCalls
	if len(calls) != 1 || string(calls[0].Arguments) != `{"p":1}` {
		t.Fatalf("tool calls = %+v", calls)
	}
}
