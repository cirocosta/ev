package kube

import (
	"context"
	"fmt"
	"io"
	"os/exec"
	"regexp"
	"strings"
	"sync"
	"time"
)

// Connection holds a local tunnel to a retained worker.
type Connection struct {
	URL, Token string
	cancel     context.CancelFunc
	done       <-chan struct{}
	once       sync.Once
}

// Close stops and reaps only the local tunnel, never the retained worker.
func (c *Connection) Close() {
	c.once.Do(func() {
		if c.cancel != nil {
			c.cancel()
			<-c.done
		}
	})
}

var forwardPattern = regexp.MustCompile(`Forwarding from 127\.0\.0\.1:([0-9]+) -> 8080`)

type forwardOutput struct {
	mu    sync.Mutex
	text  string
	ready chan string
}

func (w *forwardOutput) Write(p []byte) (int, error) {
	w.mu.Lock()
	defer w.mu.Unlock()
	w.text += string(p)
	if len(w.text) > 8192 {
		w.text = w.text[len(w.text)-8192:]
	}
	if m := forwardPattern.FindStringSubmatch(w.text); m != nil {
		select {
		case w.ready <- m[1]:
		default:
		}
	}
	return len(p), nil
}

func (w *forwardOutput) diagnostic() string {
	w.mu.Lock()
	defer w.mu.Unlock()
	return strings.TrimSpace(w.text)
}

var _ io.Writer = (*forwardOutput)(nil)

func (c *Cluster) forward(ctx context.Context, child string) (*Connection, error) {
	ctx, cancel := context.WithCancel(ctx)
	cmd := exec.CommandContext(
		ctx,
		"kubectl",
		c.args("port-forward", "--address=127.0.0.1", "pod/"+name(child), ":8080")...)
	output := &forwardOutput{ready: make(chan string, 1)}
	cmd.Stdout = output
	cmd.Stderr = output
	if err := cmd.Start(); err != nil {
		cancel()
		return nil, fmt.Errorf("start worker port-forward: %w", err)
	}
	done := make(chan struct{})
	var waitErr error
	go func() { waitErr = cmd.Wait(); close(done) }()
	conn := &Connection{Token: c.token(child), cancel: cancel, done: done}
	timer := time.NewTimer(20 * time.Second)
	defer timer.Stop()
	select {
	case port := <-output.ready:
		conn.URL = "http://127.0.0.1:" + port
		return conn, nil
	case <-done:
		conn.Close()
		return nil, fmt.Errorf("worker port-forward exited: %v: %s", waitErr, output.diagnostic())
	case <-ctx.Done():
		conn.Close()
		return nil, ctx.Err()
	case <-timer.C:
		conn.Close()
		return nil, fmt.Errorf("worker port-forward readiness timed out: %s", output.diagnostic())
	}
}
