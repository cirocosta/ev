package client

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"

	"github.com/cirocosta/ev/sdk/go/api"
)

func TestSessionQueryUsesCanonicalTransportAndHeaders(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodPost || r.URL.Path != "/v1/session-query" ||
			r.Header.Get("X-Ev-Client") != "caller" ||
			r.Header.Get("Authorization") != "Bearer token" {
			t.Errorf("unexpected request: %s %s headers %v", r.Method, r.URL, r.Header)
		}
		var request api.SessionQuery
		if err := json.NewDecoder(r.Body).Decode(&request); err != nil {
			t.Error(err)
		}
		if request.Action != "identify" {
			t.Errorf("action %s", request.Action)
		}
		_ = json.NewEncoder(w).Encode(api.SessionReply{Machine: "fixture"})
	}))
	defer server.Close()
	client, err := Remote(server.URL, "token", "caller")
	if err != nil {
		t.Fatal(err)
	}
	defer client.CloseIdleConnections()
	reply, err := client.QuerySession(t.Context(), api.SessionQuery{Action: "identify"})
	if err != nil || reply.Machine != "fixture" {
		t.Fatalf("reply %+v, error %v", reply, err)
	}
}

func TestSessionQueryDoesNotRetryAmbiguousSend(t *testing.T) {
	var calls atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		calls.Add(1)
		connection, _, err := w.(http.Hijacker).Hijack()
		if err != nil {
			t.Error(err)
			return
		}
		_ = connection.Close()
	}))
	defer server.Close()
	client, err := Remote(server.URL, "token", "caller")
	if err != nil {
		t.Fatal(err)
	}
	defer client.CloseIdleConnections()
	if _, err := client.QuerySession(t.Context(), api.SessionQuery{Action: "send"}); err == nil {
		t.Fatal("lost response reported success")
	}
	if calls.Load() != 1 {
		t.Fatalf("ambiguous mutation retried %d times", calls.Load())
	}
}
