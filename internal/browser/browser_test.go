package browser

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"net"
	"strings"
	"testing"
)

func TestCleanupFailurePreventsNewGeneration(t *testing.T) {
	done := make(chan struct{})
	close(done)
	b := &Browser{runtime: &runtime{done: done, cleanupErr: errors.New("owned resources remain")}}
	if err := b.retire(); err == nil {
		t.Fatal("cleanup uncertainty hidden")
	}
	if err := b.ensure(
		t.Context(),
		t.TempDir(),
		nil,
		"open",
	); err == nil ||
		!strings.Contains(err.Error(), "cleanup") {
		t.Fatalf("new runtime allowed after uncertain retirement: %v", err)
	}
}

func TestFailedStartupKeepsUncertainOwner(t *testing.T) {
	done := make(chan struct{})
	close(done)
	cleanup := errors.New("owned resources remain")
	r := &runtime{done: done, cleanupErr: cleanup}
	owner, err := r.startupFailed(context.Canceled)
	if owner != r || !errors.Is(err, cleanup) || !errors.Is(err, context.Canceled) {
		t.Fatalf("startup lost ownership: %p, %v", owner, err)
	}
	clean := &runtime{done: done}
	if owner, err := clean.startupFailed(
		context.Canceled,
	); owner != nil ||
		!errors.Is(err, context.Canceled) {
		t.Fatalf("clean startup retained ownership: %p, %v", owner, err)
	}
}

func TestQueuedCancellationDoesNotRetireActiveBrowser(t *testing.T) {
	r := &runtime{}
	b := &Browser{runtime: r, gate: make(chan struct{}, 1)}
	b.gate <- struct{}{}
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	if _, err := b.Run(
		ctx,
		t.TempDir(),
		nil,
		Request{Action: "close"},
	); !errors.Is(
		err,
		context.Canceled,
	) {
		t.Fatalf("queued cancellation=%v", err)
	}
	if b.runtime != r {
		t.Fatal("queued call retired active browser")
	}
	<-b.gate
}

func TestSuccessfulMutationSurvivesObservationFailure(t *testing.T) {
	client, server := net.Pipe()
	t.Cleanup(func() { _ = client.Close(); _ = server.Close() })
	b := &Browser{runtime: &runtime{conn: client, reader: bufio.NewReader(client)}}
	commands := make(chan string, 3)
	go func() {
		decoder := json.NewDecoder(server)
		for {
			var cmd map[string]any
			if err := decoder.Decode(&cmd); err != nil {
				return
			}
			name, _ := cmd["action"].(string)
			commands <- name
			response := map[string]any{
				"id":      cmd["id"],
				"success": true,
				"data":    map[string]any{"clicked": true},
			}
			if name == "snapshot" {
				response["success"] = false
				response["error"] = "page changed"
			}
			if err := json.NewEncoder(server).Encode(response); err != nil {
				return
			}
		}
	}()
	o, err := b.Run(t.Context(), t.TempDir(), nil, Request{Action: "click", Selector: "#submit"})
	if err != nil || !strings.Contains(o.Text, "Action completed") ||
		!strings.Contains(o.Text, "Do not repeat") {
		t.Fatalf("mutation result=%q, %v", o.Text, err)
	}
	if _, err := b.Run(t.Context(), t.TempDir(), nil, Request{Action: "read"}); err != nil {
		t.Fatal(err)
	}
	for _, want := range []string{"click", "snapshot", "gettext"} {
		if got := <-commands; got != want {
			t.Fatalf("commands=%q, want %q", got, want)
		}
	}
	if len(commands) != 0 {
		t.Fatal("mutation was retried")
	}
}
