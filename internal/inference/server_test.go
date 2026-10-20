package inference_test

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/inference"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/server"
)

type fixedProvider struct{}

func (fixedProvider) Model() string { return "host-fixed" }

func (fixedProvider) Complete(
	_ context.Context,
	r llm.Request,
	_ llm.Stream,
) (llm.Response, error) {
	return llm.Response{Message: llm.Message{Text: r.Session}}, nil
}

func TestPumpAuthenticatedServer(t *testing.T) {
	const child = "0123456789abcdef0123456789abcdef"
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	mailbox := inference.New("worker-model")
	handler := server.Handler(
		server.Config{Inference: mailbox.Handler(), WorkerSession: child},
		false,
		"secret",
	)
	var posts atomic.Int32
	worker := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodPost {
			posts.Add(1)
			if got := r.Header.Get(server.HeaderClient); got != child {
				t.Errorf("client header = %q, want %q", got, child)
			}
		}
		handler.ServeHTTP(w, r)
	}))
	defer worker.Close()
	pumpCtx, stop := context.WithCancel(ctx)
	defer stop()
	done := make(chan error, 1)
	go func() { done <- inference.Pump(pumpCtx, worker.URL, "secret", child, fixedProvider{}) }()
	for range 2 {
		response, err := mailbox.Complete(ctx, llm.Request{Session: child}, nil)
		if err != nil || response.Message.Text != child {
			t.Fatalf("response=%+v err=%v", response, err)
		}
	}
	stop()
	if err := <-done; !errors.Is(err, context.Canceled) {
		t.Fatal(err)
	}
	if posts.Load() != 2 {
		t.Fatalf("posts = %d, want 2", posts.Load())
	}
}
