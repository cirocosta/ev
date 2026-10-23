package microvm

import (
	"context"
	"errors"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

func testAPI(t *testing.T, handler http.HandlerFunc) *apiClient {
	t.Helper()
	dir, err := os.MkdirTemp("", "ev-api-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(dir) })
	path := filepath.Join(dir, "api")
	listener, err := net.Listen("unix", path)
	if err != nil {
		t.Fatal(err)
	}
	server := &http.Server{Handler: handler, ReadHeaderTimeout: time.Second}
	t.Cleanup(func() { _ = server.Close() })
	go func() { _ = server.Serve(listener) }()
	api := newAPI(path)
	t.Cleanup(api.client.CloseIdleConnections)
	return api
}

func TestAPIRequestCancellation(t *testing.T) {
	entered := make(chan struct{})
	api := testAPI(t, func(_ http.ResponseWriter, r *http.Request) {
		close(entered)
		<-r.Context().Done()
	})
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	done := make(chan error, 1)
	go func() { _, err := api.info(ctx); done <- err }()
	<-entered
	cancel()
	select {
	case err := <-done:
		if !errors.Is(err, context.Canceled) {
			t.Fatalf("request: %v", err)
		}
	case <-time.After(time.Second):
		t.Fatal("request ignored cancellation")
	}
}

func TestAPIBoundsAndRedirects(t *testing.T) {
	for _, test := range []struct {
		name   string
		status int
		body   string
	}{
		{"oversize", http.StatusOK, strings.Repeat("x", maxAPIResponse+1)},
		{"malformed", http.StatusOK, "{"},
		{"redirect", http.StatusTemporaryRedirect, ""},
		{"failure", http.StatusBadRequest, "private details must not be reflected"},
	} {
		t.Run(test.name, func(t *testing.T) {
			var calls atomic.Int32
			api := testAPI(t, func(w http.ResponseWriter, _ *http.Request) {
				calls.Add(1)
				w.Header().Set("Location", "http://must-not-be-contacted.invalid/")
				w.WriteHeader(test.status)
				_, _ = w.Write([]byte(test.body))
			})
			if _, err := api.info(
				t.Context(),
			); err == nil ||
				strings.Contains(err.Error(), "private details") {
				t.Fatalf("response accepted or body reflected: %v", err)
			}
			// the response completes before this check; redirects must not be followed.
			if calls.Load() != 1 {
				t.Fatalf("requests: %d", calls.Load())
			}
		})
	}
}
