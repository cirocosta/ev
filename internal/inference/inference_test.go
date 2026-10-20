package inference

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/llm"
)

type testProvider struct {
	call func(context.Context, llm.Request) (llm.Response, error)
}

func (testProvider) Model() string { return "host-fixed" }

func (p testProvider) Complete(
	ctx context.Context,
	r llm.Request,
	_ llm.Stream,
) (llm.Response, error) {
	return p.call(ctx, r)
}

func testContext(t *testing.T) context.Context {
	t.Helper()
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	t.Cleanup(cancel)
	return ctx
}

func startCall(ctx context.Context, m *Mailbox, session string) <-chan error {
	done := make(chan error, 1)
	go func() {
		response, err := m.Complete(
			ctx,
			llm.Request{
				Session: session,
				Blob:    func(string) ([]byte, error) { panic("blob called") },
			},
			nil,
		)
		if err == nil && response.Message.Text != "answer" {
			err = fmt.Errorf("unexpected response: %+v", response)
		}
		done <- err
	}()
	return done
}

func TestRoundTrip(t *testing.T) {
	for _, limit := range []bool{false, true} {
		t.Run(fmt.Sprint("context_limit=", limit), func(t *testing.T) {
			ctx := testContext(t)
			m := New("worker-model")
			if m.Model() != "worker-model" {
				t.Fatal(m.Model())
			}
			handler := m.Handler()
			server := httptest.NewServer(
				http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
					if r.Header.Get("X-Ev-Client") != "child" {
						t.Error("missing full child client ID")
					}
					if r.Header.Get("Authorization") != "Bearer secret" {
						t.Error("missing token")
					}
					handler.ServeHTTP(w, r)
				}),
			)
			defer server.Close()
			done := startCall(ctx, m, "child")
			pumpCtx, cancel := context.WithCancel(ctx)
			defer cancel()
			pumpDone := make(chan error, 1)
			go func() {
				pumpDone <- Pump(pumpCtx, server.URL, "secret", "child", testProvider{func(up context.Context, r llm.Request) (llm.Response, error) {
					if r.Session != "child" || r.Blob != nil {
						t.Error("invalid forwarded request")
					}
					deadline, ok := up.Deadline()
					if !ok || time.Until(deadline) > 10*time.Minute {
						t.Error("missing upstream bound")
					}
					if limit {
						return llm.Response{}, fmt.Errorf("wrapped: %w", llm.ErrContextLimit)
					}
					return llm.Response{Message: llm.Message{Text: "answer"}}, nil
				}})
			}()
			err := <-done
			if limit != errors.Is(err, llm.ErrContextLimit) || (!limit && err != nil) {
				t.Fatal(err)
			}
			cancel()
			if err := <-pumpDone; !errors.Is(err, context.Canceled) {
				t.Fatal(err)
			}
		})
	}
}

func TestPendingSurvivesPollAndPumpDisconnect(t *testing.T) {
	ctx := testContext(t)
	m := New("model")
	server := httptest.NewServer(m.Handler())
	defer server.Close()
	done := startCall(ctx, m, "child")
	first, err := poll(ctx, server.Client(), server.URL, "", "child")
	if err != nil {
		t.Fatal(err)
	}
	second, err := poll(ctx, server.Client(), server.URL, "", "child")
	if err != nil {
		t.Fatal(err)
	}
	if first.ID != second.ID {
		t.Fatal("poll changed request ID")
	}
	pumpCtx, cancel := context.WithCancel(ctx)
	detached := make(chan error, 1)
	go func() {
		detached <- Pump(pumpCtx, server.URL, "", "child", testProvider{func(c context.Context, _ llm.Request) (llm.Response, error) {
			cancel()
			<-c.Done()
			return llm.Response{}, c.Err()
		}})
	}()
	if err := <-detached; !errors.Is(err, context.Canceled) {
		t.Fatal(err)
	}
	select {
	case err := <-done:
		t.Fatalf("detach released worker: %v", err)
	default:
	}
	if err := deliver(
		ctx,
		server.Client(),
		server.URL,
		"",
		"child",
		wireResponse{ID: first.ID, Response: llm.Response{Message: llm.Message{Text: "answer"}}},
	); err != nil {
		t.Fatal(err)
	}
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	// a lost success response can be retried after the caller has cleared state.
	if err := deliver(
		ctx,
		server.Client(),
		server.URL,
		"",
		"child",
		wireResponse{ID: first.ID},
	); err != nil {
		t.Fatal(err)
	}
}

func TestCancellationAndConcurrentCall(t *testing.T) {
	ctx := testContext(t)
	m := New("model")
	server := httptest.NewServer(m.Handler())
	defer server.Close()
	callCtx, cancel := context.WithCancel(ctx)
	done := startCall(callCtx, m, "child")
	old, err := poll(ctx, server.Client(), server.URL, "", "child")
	if err != nil {
		t.Fatal(err)
	}
	if _, err := m.Complete(ctx, llm.Request{}, nil); err == nil {
		t.Fatal("accepted concurrent call")
	}
	cancel()
	if err := <-done; !errors.Is(err, context.Canceled) {
		t.Fatal(err)
	}
	m.mu.Lock()
	p := m.pending
	m.mu.Unlock()
	if p != nil {
		t.Fatal("pending not cleared")
	}
	data, _ := json.Marshal(wireResponse{ID: old.ID})
	response, err := http.Post(
		server.URL+"/v1/inference/response",
		"application/json",
		strings.NewReader(string(data)),
	)
	if err != nil {
		t.Fatal(err)
	}
	_ = response.Body.Close()
	if response.StatusCode != http.StatusConflict {
		t.Fatal(response.Status)
	}
}

func TestLongPollCancellation(t *testing.T) {
	m := New("model")
	ctx, cancel := context.WithCancel(testContext(t))
	request := httptest.NewRequest(http.MethodGet, "/v1/inference/request", nil).WithContext(ctx)
	done := make(chan struct{})
	go func() { m.Handler().ServeHTTP(httptest.NewRecorder(), request); close(done) }()
	cancel()
	select {
	case <-done:
	case <-time.After(time.Second):
		t.Fatal("long poll did not cancel")
	}
}

func TestSessionMismatch(t *testing.T) {
	ctx := testContext(t)
	m := New("model")
	server := httptest.NewServer(m.Handler())
	defer server.Close()
	callCtx, cancel := context.WithCancel(ctx)
	defer cancel()
	done := startCall(callCtx, m, "wrong-child")
	err := Pump(
		ctx,
		server.URL,
		"",
		"child",
		testProvider{func(context.Context, llm.Request) (llm.Response, error) {
			t.Error("called provider")
			return llm.Response{}, nil
		}},
	)
	if err == nil || !strings.Contains(err.Error(), "session") {
		t.Fatal(err)
	}
	cancel()
	if err := <-done; !errors.Is(err, context.Canceled) {
		t.Fatal(err)
	}
}

func TestAttachmentsAndBodyBounds(t *testing.T) {
	m := New("model")
	_, err := m.Complete(
		testContext(t),
		llm.Request{Messages: []llm.Message{{Attachments: []llm.Attachment{{Ref: "x"}}}}},
		nil,
	)
	if err == nil {
		t.Fatal("accepted attachment")
	}
	_, err = m.Complete(
		testContext(t),
		llm.Request{Instructions: strings.Repeat("x", maxBody)},
		nil,
	)
	if err == nil {
		t.Fatal("accepted large request")
	}
	request := httptest.NewRequest(
		http.MethodPost,
		"/v1/inference/response",
		strings.NewReader(strings.Repeat("x", maxBody+1)),
	)
	recorder := httptest.NewRecorder()
	m.Handler().ServeHTTP(recorder, request)
	if recorder.Code != http.StatusBadRequest {
		t.Fatal(recorder.Code)
	}
}

func TestDeliveryRetriesWithoutRepeatingInference(t *testing.T) {
	for _, lost := range []bool{false, true} {
		t.Run(fmt.Sprint("lost_ack=", lost), func(t *testing.T) {
			ctx := testContext(t)
			m := New("model")
			var posts, calls atomic.Int32
			handler := m.Handler()
			server := httptest.NewServer(
				http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
					if r.Method == http.MethodPost && posts.Add(1) == 1 {
						if lost {
							handler.ServeHTTP(httptest.NewRecorder(), r)
						}
						conn, _, err := w.(http.Hijacker).Hijack()
						if err != nil {
							t.Error(err)
							return
						}
						_ = conn.Close()
						return
					}
					handler.ServeHTTP(w, r)
				}),
			)
			defer server.Close()
			done := startCall(ctx, m, "child")
			pumpCtx, cancel := context.WithCancel(ctx)
			defer cancel()
			pumpDone := make(chan error, 1)
			go func() {
				pumpDone <- Pump(pumpCtx, server.URL, "", "child", testProvider{func(context.Context, llm.Request) (llm.Response, error) {
					calls.Add(1)
					return llm.Response{Message: llm.Message{Text: "answer"}}, nil
				}})
			}()
			if err := <-done; err != nil {
				t.Fatal(err)
			}
			for posts.Load() < 2 {
				select {
				case <-ctx.Done():
					t.Fatal(ctx.Err())
				case <-time.After(time.Millisecond):
				}
			}
			cancel()
			if err := <-pumpDone; !errors.Is(err, context.Canceled) {
				t.Fatal(err)
			}
			if calls.Load() != 1 {
				t.Fatal("repeated upstream inference")
			}
		})
	}
}

func TestRedirectAndProxyDisabled(t *testing.T) {
	var leaked atomic.Int32
	target := httptest.NewServer(
		http.HandlerFunc(
			func(w http.ResponseWriter, _ *http.Request) { leaked.Add(1); w.WriteHeader(500) },
		),
	)
	defer target.Close()
	t.Setenv("HTTP_PROXY", target.URL)
	t.Setenv("HTTPS_PROXY", target.URL)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		http.Redirect(w, r, target.URL, http.StatusTemporaryRedirect)
	}))
	defer server.Close()
	err := Pump(testContext(t), server.URL, "secret", "child", testProvider{})
	if err == nil {
		t.Fatal("accepted redirect")
	}
	if leaked.Load() != 0 {
		t.Fatal("token sent through redirect or proxy")
	}
}

func TestOversizePollAndResponse(t *testing.T) {
	ctx := testContext(t)
	server := httptest.NewServer(
		http.HandlerFunc(
			func(w http.ResponseWriter, _ *http.Request) { _, _ = io.WriteString(w, strings.Repeat("x", maxBody+1)) },
		),
	)
	defer server.Close()
	if _, err := poll(ctx, server.Client(), server.URL, "", "child"); err == nil {
		t.Fatal("accepted oversized poll")
	}
	m := New("model")
	worker := httptest.NewServer(m.Handler())
	defer worker.Close()
	done := startCall(ctx, m, "child")
	request, err := poll(ctx, worker.Client(), worker.URL, "", "child")
	if err != nil {
		t.Fatal(err)
	}
	err = deliver(
		ctx,
		worker.Client(),
		worker.URL,
		"",
		"child",
		wireResponse{
			ID:       request.ID,
			Response: llm.Response{Message: llm.Message{Text: strings.Repeat("x", maxBody)}},
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	if err := <-done; err == nil || !strings.Contains(err.Error(), "exceeds") {
		t.Fatal(err)
	}
}

func TestPollRetriesIdleDeadline(t *testing.T) {
	ctx := testContext(t)
	var polls atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if polls.Add(1) == 1 {
			<-r.Context().Done()
			return
		}
		_, _ = io.WriteString(w, `{"ID":"next-call","Session":"child"}`)
	}))
	defer server.Close()
	client := server.Client()
	client.Timeout = 30 * time.Millisecond
	request, err := poll(ctx, client, server.URL, "secret", "child")
	if err != nil || request.ID != "next-call" || polls.Load() != 2 {
		t.Fatalf("request=%+v polls=%d err=%v", request, polls.Load(), err)
	}
}

func TestPollStopsOnProtocolFailure(t *testing.T) {
	for _, status := range []int{http.StatusUnauthorized, http.StatusInternalServerError, http.StatusOK} {
		t.Run(fmt.Sprint(status), func(t *testing.T) {
			var polls atomic.Int32
			server := httptest.NewServer(
				http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
					polls.Add(1)
					w.WriteHeader(status)
					_, _ = io.WriteString(w, "invalid JSON")
				}),
			)
			defer server.Close()
			if _, err := poll(
				testContext(t),
				server.Client(),
				server.URL,
				"secret",
				"child",
			); err == nil {
				t.Fatal("accepted protocol failure")
			}
			if polls.Load() != 1 {
				t.Fatal("retried protocol failure")
			}
		})
	}
}

func TestPollStopsOnParentDeadline(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(_ http.ResponseWriter, r *http.Request) {
		<-r.Context().Done()
	}))
	defer server.Close()
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Millisecond)
	defer cancel()
	if _, err := poll(
		ctx,
		server.Client(),
		server.URL,
		"secret",
		"child",
	); !errors.Is(
		err,
		context.DeadlineExceeded,
	) {
		t.Fatalf("error = %v, want deadline exceeded", err)
	}
}
