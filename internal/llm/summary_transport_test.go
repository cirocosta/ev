package llm

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

func TestSummaryRetriesHTTP2StreamReset(t *testing.T) {
	server := httptest.NewUnstartedServer(
		http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.ProtoMajor != 2 {
				t.Errorf("protocol = %s, want HTTP/2", r.Proto)
			}
			w.Header().Set("Content-Type", "text/event-stream")
			writeSSE(w, sse(`{"choices":[{"index":0,"delta":{"content":"partial summary"}}]}`))
			w.(http.Flusher).Flush()
			panic(http.ErrAbortHandler)
		}),
	)
	server.EnableHTTP2 = true
	server.StartTLS()
	t.Cleanup(server.Close)
	chat, err := NewChat(ChatConfig{
		Name:  RouterName,
		Model: "summary-test", URL: server.URL,
		Key: func() (string, error) { return "test-only", nil },
	})
	if err != nil {
		t.Fatal(err)
	}
	chat.client = server.Client()
	_, err = chat.Complete(t.Context(), Request{SingleAttempt: true}, nil)
	if err == nil || !Transient(err) {
		t.Fatalf("summary stream reset must be retryable: %T: %v", err, err)
	}
}

func TestSummaryInvalidEventsAreNotTransportRetries(t *testing.T) {
	for _, data := range []string{"not json", strings.Repeat("x", maxEventBytes+1)} {
		chat := newChat(t, func(w http.ResponseWriter, _ *http.Request) {
			writeSSE(w, sse(data))
		})
		_, err := chat.Complete(t.Context(), Request{SingleAttempt: true}, nil)
		if err == nil || Transient(err) {
			t.Fatalf("invalid event must not be retryable: %T: %v", err, err)
		}
	}
}
