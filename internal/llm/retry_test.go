package llm

import (
	"bufio"
	"context"
	"crypto/x509"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"strings"
	"sync/atomic"
	"syscall"
	"testing"
	"time"
)

func shortRetryBackoff(t *testing.T) {
	t.Helper()
	old := retryBackoff
	retryBackoff = time.Millisecond
	t.Cleanup(func() { retryBackoff = old })
}

func TestRetryDelayTransientFailures(t *testing.T) {
	for _, tc := range []struct {
		name  string
		err   error
		retry bool
	}{
		{"header timeout", &url.Error{Op: "Post", URL: codexURL, Err: os.ErrDeadlineExceeded}, true},
		{"connection reset", &url.Error{Op: "Post", URL: codexURL, Err: &net.OpError{Op: "read", Net: "tcp", Err: syscall.ECONNRESET}}, true},
		{"dial refused", &net.OpError{Op: "dial", Net: "tcp", Err: syscall.ECONNREFUSED}, true},
		{"request EOF", &url.Error{Op: "Post", URL: codexURL, Err: io.EOF}, true},
		{"truncated stream", io.ErrUnexpectedEOF, true},
		{"stream read", fmt.Errorf("%w: %w", errStreamRead, syscall.ECONNRESET), true},
		{"internal server error", &apiError{status: 500}, true},
		{"other server error", &apiError{status: 501}, true},
		{"rate limit", &apiError{status: 429}, true},
		{"overloaded", &apiError{code: "server_is_overloaded"}, true},
		{"canceled", &url.Error{Op: "Post", URL: codexURL, Err: context.Canceled}, false},
		{"canceled stream", fmt.Errorf("%w: %w", errStreamRead, context.Canceled), false},
		{"certificate", &url.Error{Op: "Post", URL: codexURL, Err: x509.UnknownAuthorityError{}}, false},
		{"wrapped certificate", &net.OpError{Op: "dial", Err: x509.UnknownAuthorityError{}}, false},
		{"permanent DNS", &net.OpError{Op: "dial", Err: &net.DNSError{IsNotFound: true}}, false},
		{"temporary DNS", &net.OpError{Op: "dial", Err: &net.DNSError{IsTemporary: true}}, true},
		{"context limit on server error", &apiError{status: 500, code: "context_length_exceeded"}, false},
		{"bad URL", &url.Error{Op: "Post", URL: ":", Err: errors.New("invalid URL")}, false},
		{"bad event", errors.New("invalid provider event"), false},
		{"event limit", bufio.ErrTooLong, false},
		{"context limit", &apiError{status: 400, code: "context_length_exceeded"}, false},
		{"authentication", &apiError{status: 401}, false},
		{"forbidden", &apiError{status: 403}, false},
		{"success", nil, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			_, retry := retryDelay(1, fmt.Errorf("completion: %w", tc.err), false)
			if tc.err == nil {
				_, retry = retryDelay(1, nil, false)
			}
			if retry != tc.retry {
				t.Fatalf("retry=%v, want %v for %v", retry, tc.retry, tc.err)
			}
		})
	}
}

func TestRetryDelayBackoff(t *testing.T) {
	for attempt := 1; attempt < maxAttempts; attempt++ {
		base := 200 * time.Millisecond << (attempt - 1)
		for range 20 {
			delay, retry := retryDelay(attempt, &apiError{status: 503}, false)
			if !retry || delay < base*9/10 || delay > base*11/10 {
				t.Fatalf(
					"attempt %d: delay=%v retry=%v, want within 10%% of %v",
					attempt,
					delay,
					retry,
					base,
				)
			}
		}
	}
	if _, retry := retryDelay(maxAttempts, &apiError{status: 503}, false); retry {
		t.Fatal("retry budget exceeded")
	}
	for _, tc := range []struct {
		header string
		want   time.Duration
	}{
		{"0", 0}, {"3", 3 * time.Second}, {"999", 10 * time.Second},
	} {
		delay, retry := retryDelay(1, &apiError{status: 503, retryAfter: tc.header}, false)
		if !retry || delay != tc.want {
			t.Fatalf("Retry-After %q: delay=%v retry=%v, want %v", tc.header, delay, retry, tc.want)
		}
	}
	if delay, retry := retryDelay(1, &apiError{status: 401}, true); !retry || delay != 0 {
		t.Fatalf("auth refresh: delay=%v retry=%v", delay, retry)
	}
}

// retryProvider exercises both callers of the shared policy without real credentials.
func retryProvider(t *testing.T, kind string, transport http.RoundTripper) Provider {
	t.Helper()
	if kind == "codex" {
		return newCodex(t, ownedHome(t, "test-token"), "", transport)
	}
	c, err := NewChat(
		ChatConfig{
			Name:  "test",
			Model: "test",
			URL:   "http://fixture.invalid",
			Key:   func() (string, error) { return "test-key", nil },
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	c.client.Transport = transport
	return c
}

func retrySuccess(kind string) string {
	if kind == "codex" {
		return sse(`{"type":"response.output_text.delta","delta":"ok"}`, completed)
	}
	return sse(`{"choices":[{"index":0,"delta":{"content":"ok"}}]}`, chatStop, "[DONE]")
}

func TestCompletionRetriesResponseHeaderTimeout(t *testing.T) {
	shortRetryBackoff(t)
	for _, kind := range []string{"codex", "chat"} {
		t.Run(kind, func(t *testing.T) {
			var calls atomic.Int32
			server := httptest.NewUnstartedServer(
				http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
					if r.ProtoMajor != 2 {
						t.Errorf("protocol=%s, want HTTP/2", r.Proto)
					}
					if calls.Add(1) == 1 {
						select {
						case <-r.Context().Done():
						case <-time.After(200 * time.Millisecond):
						}
						return
					}
					writeSSE(w, retrySuccess(kind))
				}),
			)
			server.EnableHTTP2 = true
			server.StartTLS()
			defer server.Close()
			transport := server.Client().Transport.(*http.Transport).Clone()
			transport.ResponseHeaderTimeout = 50 * time.Millisecond
			defer transport.CloseIdleConnections()
			endpoint, err := url.Parse(server.URL)
			if err != nil {
				t.Fatal(err)
			}
			provider := retryProvider(
				t,
				kind,
				roundTripFunc(func(r *http.Request) (*http.Response, error) {
					r = r.Clone(r.Context())
					r.URL = endpoint
					return transport.RoundTrip(r)
				}),
			)
			ctx, cancel := context.WithTimeout(t.Context(), 2*time.Second)
			defer cancel()
			got, err := provider.Complete(ctx, Request{}, nil)
			if err != nil || got.Message.Text != "ok" || calls.Load() != 2 ||
				got.Stats.Retries != 1 ||
				got.Stats.RetryWait <= 0 {
				t.Fatalf("response=%+v err=%v requests=%d", got, err, calls.Load())
			}
		})
	}
}

func TestCompletionRetryBoundaries(t *testing.T) {
	shortRetryBackoff(t)
	for _, kind := range []string{"codex", "chat"} {
		for _, tc := range []struct {
			name   string
			single bool
			cancel bool
			want   int
		}{
			{"exhausted", false, false, 5},
			{"single attempt", true, false, 1},
			{"canceled", false, true, 1},
		} {
			t.Run(kind+"/"+tc.name, func(t *testing.T) {
				ctx, cancel := context.WithCancel(t.Context())
				defer cancel()
				calls := 0
				provider := retryProvider(
					t,
					kind,
					roundTripFunc(func(*http.Request) (*http.Response, error) {
						calls++
						if tc.cancel {
							cancel()
						}
						return nil, os.ErrDeadlineExceeded
					}),
				)
				got, err := provider.Complete(ctx, Request{SingleAttempt: tc.single}, nil)
				if err == nil || calls != tc.want {
					t.Fatalf("response=%+v err=%v requests=%d, want %d", got, err, calls, tc.want)
				}
			})
		}
	}
}

func TestCompletionRetriesTruncatedStreamOnlyBeforeOutput(t *testing.T) {
	shortRetryBackoff(t)
	for _, kind := range []string{"codex", "chat"} {
		for _, output := range retryOutputs(kind) {
			t.Run(kind+"/"+output.name, func(t *testing.T) {
				calls := 0
				provider := retryProvider(
					t,
					kind,
					roundTripFunc(func(*http.Request) (*http.Response, error) {
						calls++
						body := retrySuccess(kind)
						if calls == 1 {
							body = output.body
						}
						return &http.Response{
							StatusCode: 200,
							Header:     http.Header{"Content-Type": {"text/event-stream"}},
							Body:       io.NopCloser(strings.NewReader(body)),
						}, nil
					}),
				)
				var stream recorder
				got, err := provider.Complete(t.Context(), Request{}, &stream)
				if output.name == "before output" {
					if err != nil || calls != 2 || got.Message.Text != "ok" ||
						got.Stats.Retries != 1 {
						t.Fatalf("response=%+v err=%v requests=%d", got, err, calls)
					}
				} else if !errors.Is(err, io.ErrUnexpectedEOF) || calls != 1 {
					t.Fatalf("response=%+v err=%v requests=%d", got, err, calls)
				}
				if output.name == "text" && stream.text.String() != "visible" {
					t.Fatalf("text callback=%q", stream.text.String())
				}
				if output.name == "reasoning" && stream.thinking != 1 {
					t.Fatalf("thinking callbacks=%d", stream.thinking)
				}
			})
		}
	}
}

type retryOutput struct{ name, body string }

func retryOutputs(kind string) []retryOutput {
	if kind == "codex" {
		return []retryOutput{
			{"before output", sse(`{"type":"response.created"}`)},
			{"text", sse(`{"type":"response.output_text.delta","delta":"visible"}`)},
			{"refusal", sse(`{"type":"response.refusal.delta","delta":"no"}`)},
			{"unknown event", sse(`{"type":"response.future_event"}`)},
			{"empty item", sse(`{"type":"response.output_item.added","item":{}}`)},
			{"reasoning", sse(`{"type":"response.reasoning_summary_text.delta","delta":"hidden"}`)},
			{
				"tool",
				sse(
					`{"type":"response.output_item.added","item":{"type":"function_call","call_id":"call","name":"shell","arguments":"{}"}}`,
				),
			},
		}
	}
	return []retryOutput{
		{"before output", sse(`{"choices":[{"index":0,"delta":{"role":"assistant"}}]}`)},
		{"text", sse(`{"choices":[{"index":0,"delta":{"content":"visible"}}]}`)},
		{"refusal", sse(`{"choices":[{"index":0,"delta":{"refusal":"no"}}]}`)},
		{"reasoning", sse(`{"choices":[{"index":0,"delta":{"reasoning":"hidden"}}]}`)},
		{
			"tool",
			sse(
				`{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call","function":{"name":"shell","arguments":"{}"}}]}}]}`,
			),
		},
	}
}

func TestWaitRetryCancellation(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	if err := waitRetry(ctx, time.Hour); !errors.Is(err, context.Canceled) {
		t.Fatalf("waitRetry=%v", err)
	}
}

func TestCompletionCallerDeadlineStopsRetries(t *testing.T) {
	for _, kind := range []string{"codex", "chat"} {
		t.Run(kind, func(t *testing.T) {
			calls := 0
			provider := retryProvider(
				t,
				kind,
				roundTripFunc(func(r *http.Request) (*http.Response, error) {
					calls++
					<-r.Context().Done()
					return nil, r.Context().Err()
				}),
			)
			ctx, cancel := context.WithTimeout(t.Context(), 10*time.Millisecond)
			defer cancel()
			_, err := provider.Complete(ctx, Request{}, nil)
			if !errors.Is(err, context.DeadlineExceeded) || calls != 1 {
				t.Fatalf("err=%v requests=%d", err, calls)
			}
		})
	}
}

func TestCodexRetryBudgetIncludesAuthRefresh(t *testing.T) {
	shortRetryBackoff(t)
	for _, last := range []int{200, 500} {
		t.Run(http.StatusText(last), func(t *testing.T) {
			calls, refreshes := 0, 0
			fresh := jwt(t, time.Now().Add(time.Hour), "test-account")
			statuses := []int{500, 401, 503, 504, last}
			provider := newCodex(t, ownedHome(t, "old"), "", fakeOpenAI{
				token: func(w http.ResponseWriter, _ *http.Request) {
					refreshes++
					_, _ = fmt.Fprintf(w, `{"access_token":%q,"expires_in":3600}`, fresh)
				},
				responses: func(w http.ResponseWriter, r *http.Request) {
					calls++
					if calls > len(statuses) {
						t.Fatalf("unexpected attempt %d", calls)
					}
					if calls > 2 && r.Header.Get("Authorization") != "Bearer "+fresh {
						t.Error("refreshed credentials not used")
					}
					w.WriteHeader(statuses[calls-1])
					if statuses[calls-1] == 200 {
						_, _ = io.WriteString(w, retrySuccess("codex"))
					}
				},
			})
			got, err := provider.Complete(t.Context(), Request{}, nil)
			if (err == nil) != (last == 200) || calls != 5 || refreshes != 1 ||
				got.Stats.Retries != 4 {
				t.Fatalf("response=%+v err=%v requests=%d refreshes=%d", got, err, calls, refreshes)
			}
		})
	}
}
