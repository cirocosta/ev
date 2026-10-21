package transcription

import (
	"bufio"
	"context"
	"crypto/sha1"
	"encoding/base64"
	"fmt"
	"net"
	"net/http"
	"testing"
	"time"

	"golang.org/x/net/websocket"
)

// observedConnection reports writes before net.Pipe blocks on the unread peer.
type observedConnection struct {
	net.Conn
	writes chan struct{}
}

func (c *observedConnection) Write(p []byte) (int, error) {
	if c.writes != nil {
		select {
		case c.writes <- struct{}{}:
		default:
		}
	}
	return c.Conn.Write(p)
}

func blockedConnection(t *testing.T) (*websocket.Conn, net.Conn, <-chan struct{}) {
	t.Helper()
	client, peer := net.Pipe()
	t.Cleanup(func() { _ = client.Close(); _ = peer.Close() })
	_ = client.SetDeadline(time.Now().Add(10 * time.Second))
	_ = peer.SetDeadline(time.Now().Add(10 * time.Second))
	handshake := make(chan error, 1)
	go func() {
		r, err := http.ReadRequest(bufio.NewReader(peer))
		if err == nil {
			key := r.Header.Get("Sec-WebSocket-Key")
			sum := sha1.Sum([]byte(key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"))
			_, err = fmt.Fprintf(
				peer,
				"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: %s\r\n\r\n",
				base64.StdEncoding.EncodeToString(sum[:]),
			)
		}
		handshake <- err
	}()
	cfg, err := websocket.NewConfig("ws://127.0.0.1", "http://127.0.0.1")
	if err != nil {
		t.Fatal(err)
	}
	observed := &observedConnection{Conn: client}
	conn, err := websocket.NewClient(cfg, observed)
	if err != nil {
		t.Fatal(err)
	}
	if err := <-handshake; err != nil {
		t.Fatal(err)
	}
	observed.writes = make(chan struct{}, 1)
	return conn, peer, observed.writes
}

// startOperation registers cleanup before starting work. Cleanup unblocks the
// transport and joins the goroutine even when a regression makes the test fail.
func startOperation(t *testing.T, peer net.Conn, f func() error) <-chan error {
	t.Helper()
	result := make(chan error, 1)
	done := make(chan struct{})
	t.Cleanup(func() {
		_ = peer.Close()
		select {
		case <-done:
		case <-time.After(5 * time.Second):
			t.Error("operation did not exit after transport cleanup")
		}
	})
	go func() {
		defer close(done)
		result <- f()
	}()
	return result
}

func awaitWrite(t *testing.T, writes <-chan struct{}) {
	t.Helper()
	select {
	case <-writes:
	case <-time.After(time.Second):
		t.Fatal("operation did not reach a transport write")
	}
}

func awaitFailure(t *testing.T, result <-chan error) {
	t.Helper()
	select {
	case err := <-result:
		if err == nil {
			t.Fatal("expected session failure")
		}
	case <-time.After(time.Second):
		t.Fatal("session remained blocked on the unread transport")
	}
}

func TestCloseOnCancelBackpressure(t *testing.T) {
	conn, peer, writes := blockedConnection(t)
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	stop := closeOnCancel(ctx, conn)
	defer stop()
	result := startOperation(t, peer, func() error {
		return websocket.Message.Send(conn, "blocked audio")
	})
	awaitWrite(t, writes)
	cancel()
	awaitFailure(t, result)
}

func TestSenderFailureBackpressure(t *testing.T) {
	conn, peer, _ := blockedConnection(t)
	result := startOperation(t, peer, func() error {
		_, err := runSession(context.Background(), conn, Audio{SampleRate: 0},
			time.Now(), make(chan Audio), event{Type: "session.started", Sequence: 1}, nil)
		return err
	})
	// invalid audio fails before any audio write. Closing must still unblock the
	// receiver even though the peer will not read a websocket close frame.
	awaitFailure(t, result)
}

func TestRunSessionCleanupBackpressure(t *testing.T) {
	conn, peer, writes := blockedConnection(t)
	result := startOperation(t, peer, func() error {
		_, err := runSession(context.Background(), conn,
			Audio{PCM: make([]byte, 160), SampleRate: 8000}, time.Now(), make(chan Audio),
			event{Type: "session.started", Sequence: 1}, nil)
		return err
	})
	awaitWrite(t, writes)
	// net.Pipe is full duplex: deliver an error while the audio write is blocked.
	// this enters runSession's deferred cancellation without a parent cancel.
	message := `{"type":"session.error","sequence_no":2}`
	if _, err := peer.Write(append([]byte{0x81, byte(len(message))}, message...)); err != nil {
		t.Fatal(err)
	}
	awaitFailure(t, result)
}

func TestCloseConnectionBackpressure(t *testing.T) {
	conn, peer, _ := blockedConnection(t)
	result := startOperation(t, peer, func() error {
		closeConnection(conn)
		return nil
	})
	select {
	case err := <-result:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(time.Second):
		t.Fatal("close remained blocked writing a websocket close frame")
	}
}
