package server

import (
	"context"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/inference"
	"github.com/cirocosta/ev/internal/llm"
)

func TestWorkerOnlyAcceptsItsAssignedChild(t *testing.T) {
	manager, _ := newManager(t)
	child := event.NewID()
	h := Handler(Config{
		Sessions: manager, Dir: t.TempDir(), WorkerSession: child,
		Defaults: event.Settings{Permissions: event.FullAccess},
	}, true, "")
	parent := &event.Parent{Session: event.NewID(), Call: "call-one"}
	for _, test := range []struct {
		name    string
		request CreateRequest
		status  int
	}{
		{"unrelated session", CreateRequest{ID: event.NewID()}, http.StatusForbidden},
		{"nondelegated session", CreateRequest{ID: child}, http.StatusForbidden},
		{"assigned child", CreateRequest{ID: child, Parent: parent}, http.StatusOK},
		{"idempotent retry", CreateRequest{ID: child, Parent: parent}, http.StatusOK},
	} {
		t.Run(test.name, func(t *testing.T) {
			w := post(t, h, "/v1/sessions", test.request)
			if w.Code != test.status {
				t.Fatalf("status %d, want %d: %s", w.Code, test.status, w.Body)
			}
		})
	}
	infos, err := manager.List()
	if err != nil || len(infos) != 1 || infos[0].ID != child {
		t.Fatalf("sessions: %+v, %v", infos, err)
	}
}

func TestWorkerMailboxRequiresWorkerToken(t *testing.T) {
	mailbox := inference.New("worker-model")
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	complete := make(chan error, 1)
	go func() {
		_, err := mailbox.Complete(ctx, llm.Request{Session: event.NewID()}, nil)
		complete <- err
	}()
	h := Handler(Config{Inference: mailbox.Handler()}, false, "private-worker-token")
	for _, test := range []struct {
		name, token, origin string
		status              int
	}{
		{"no token", "", "", http.StatusUnauthorized},
		{"wrong token", "host-server-token", "", http.StatusUnauthorized},
		{"browser", "private-worker-token", "https://example.test", http.StatusForbidden},
		{"worker token", "private-worker-token", "", http.StatusOK},
	} {
		t.Run(test.name, func(t *testing.T) {
			r := httptest.NewRequest(http.MethodGet, "/v1/inference/request", nil).WithContext(ctx)
			r.Header.Set("Authorization", "Bearer "+test.token)
			r.Header.Set("Origin", test.origin)
			w := httptest.NewRecorder()
			h.ServeHTTP(w, r)
			if w.Code != test.status {
				t.Fatalf("status %d, want %d: %s", w.Code, test.status, w.Body)
			}
		})
	}
	cancel()
	if err := <-complete; err == nil {
		t.Fatal("inference call did not end on cancellation")
	}
}
