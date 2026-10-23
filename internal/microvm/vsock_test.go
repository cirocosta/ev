package microvm

import (
	"bufio"
	"context"
	"errors"
	"io"
	"net"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func vsockPeer(t *testing.T, serve func(net.Conn)) string {
	t.Helper()
	dir, err := os.MkdirTemp("", "ev-vsock-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(dir) })
	path := filepath.Join(dir, "socket")
	l, err := net.Listen("unix", path)
	if err != nil {
		t.Fatal(err)
	}
	done := make(chan struct{})
	go func() {
		defer close(done)
		conn, err := l.Accept()
		if err != nil {
			return
		}
		defer func() { _ = conn.Close() }()
		_ = conn.SetDeadline(time.Now().Add(3 * time.Second))
		serve(conn)
	}()
	t.Cleanup(func() { _ = l.Close(); <-done })
	return path
}

func TestVsockAcknowledgementPreservesPayloadAndCallerLifetime(t *testing.T) {
	path := vsockPeer(t, func(conn net.Conn) {
		reader := bufio.NewReader(conn)
		line, err := reader.ReadString('\n')
		if err != nil || line != "CONNECT 8000\n" {
			t.Errorf("connection request: %q %v", line, err)
			return
		}
		_, _ = io.WriteString(conn, "OK 1073741824\nfirst guest bytes")
		body, err := io.ReadAll(reader)
		if err != nil || string(body) != "host bytes" {
			t.Errorf("guest request: %q %v", body, err)
		}
		_, _ = io.WriteString(conn, "last guest bytes")
	})
	ctx, cancel := context.WithCancel(t.Context())
	conn, err := dialVsock(ctx, path, 8000)
	if err != nil {
		cancel()
		t.Fatal(err)
	}
	defer func() { _ = conn.Close() }()
	cancel()
	_ = conn.SetDeadline(time.Now().Add(time.Second))
	_, err = io.WriteString(conn, "host bytes")
	if err != nil {
		t.Fatal(err)
	}
	if err := conn.CloseWrite(); err != nil {
		t.Fatal(err)
	}
	data, err := io.ReadAll(conn)
	if err != nil || string(data) != "first guest byteslast guest bytes" {
		t.Fatalf("guest payload: %q %v", data, err)
	}
}

func TestVsockCancellationClosesHandshake(t *testing.T) {
	started := make(chan struct{})
	path := vsockPeer(t, func(conn net.Conn) {
		reader := bufio.NewReader(conn)
		_, _ = reader.ReadString('\n')
		close(started)
		data, err := io.ReadAll(reader)
		if err != nil || len(data) != 0 {
			t.Errorf("canceled handshake did not close connection: %q %v", data, err)
		}
	})
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	result := make(chan error, 1)
	go func() {
		conn, err := dialVsock(ctx, path, 8000)
		if conn != nil {
			_ = conn.Close()
		}
		result <- err
	}()
	<-started
	cancel()
	if err := <-result; !errors.Is(err, context.Canceled) {
		t.Fatalf("lost cancellation: %v", err)
	}
}

func TestVsockRejectsMalformedAcknowledgement(t *testing.T) {
	for _, response := range []string{
		"OK\n", "BAD 5\n", "OK 0\n", "OK 4294967296\n", "OK +5\n", strings.Repeat("x", 100),
	} {
		t.Run(strings.TrimSpace(response), func(t *testing.T) {
			path := vsockPeer(t, func(conn net.Conn) {
				_, _ = bufio.NewReader(conn).ReadString('\n')
				_, _ = io.WriteString(conn, response)
			})
			conn, err := dialVsock(t.Context(), path, 8000)
			if conn != nil {
				_ = conn.Close()
			}
			if err == nil {
				t.Fatal("invalid acknowledgement accepted")
			}
		})
	}
}

func TestVsockFailureReturnsNoConnection(t *testing.T) {
	r := &Runtime{dir: t.TempDir(), done: make(chan struct{})}
	conn, err := r.Dial(t.Context(), 8000)
	if conn != nil || err == nil {
		t.Fatalf("unavailable guest returned connection=%v error=%v", conn, err)
	}
	close(r.done)
	conn, err = r.Dial(t.Context(), 8000)
	if conn != nil || err == nil {
		t.Fatalf("exited guest returned connection=%v error=%v", conn, err)
	}
}
