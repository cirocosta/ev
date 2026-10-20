package transcription

import (
	"context"
	"sync/atomic"
	"testing"
	"time"

	"golang.org/x/net/websocket"
)

func TestStartupRespectsParentDeadline(t *testing.T) {
	client := fixture(t, func(c *websocket.Conn) {
		var msg any
		for websocket.JSON.Receive(c, &msg) == nil {
			msg = nil
		}
	})
	ctx, cancel := context.WithTimeout(context.Background(), 40*time.Millisecond)
	defer cancel()
	conn, err := client.connect(ctx)
	if err != nil {
		t.Fatal(err)
	}
	defer closeConnection(conn)
	backstop := time.AfterFunc(300*time.Millisecond, func() { closeConnection(conn) })
	defer backstop.Stop()
	start := time.Now()
	_, err = startSession(ctx, conn, 8000)
	if err == nil {
		t.Fatal("accepted unacknowledged startup")
	}
	if time.Since(start) > 200*time.Millisecond {
		t.Fatal("startup extended the parent deadline")
	}
}

func TestPhaseDeadlineComposition(t *testing.T) {
	for _, limit := range []time.Duration{10 * time.Second, 15 * time.Second} {
		ctx, cancel := context.WithTimeout(context.Background(), time.Second)
		parent, _ := ctx.Deadline()
		if got := phaseDeadline(ctx, limit); !got.Equal(parent) {
			t.Errorf("phase extended parent deadline: %v > %v", got, parent)
		}
		cancel()
		before := time.Now().Add(limit)
		got := phaseDeadline(context.Background(), limit)
		after := time.Now().Add(limit)
		if got.Before(before) || got.After(after) {
			t.Errorf("phase did not enforce its own limit: %v", got)
		}
	}
}

func TestFinalizationRespectsParentDeadline(t *testing.T) {
	client := fixture(t, func(c *websocket.Conn) {
		if !ready(c) {
			return
		}
		drain(c)
		var msg any
		_ = websocket.JSON.Receive(c, &msg)
	})
	ctx, cancel := context.WithTimeout(context.Background(), 40*time.Millisecond)
	defer cancel()
	conn, err := client.connect(ctx)
	if err != nil {
		t.Fatal(err)
	}
	defer closeConnection(conn)
	if _, err := startSession(ctx, conn, 8000); err != nil {
		t.Fatal(err)
	}
	backstop := time.AfterFunc(300*time.Millisecond, func() { closeConnection(conn) })
	defer backstop.Stop()
	s := audioSender{ctx: ctx, conn: conn, rate: 8000, start: time.Now()}
	var closing atomic.Bool
	if err := s.close(&closing); err != nil {
		t.Fatal(err)
	}
	start := time.Now()
	var msg event
	if err := websocket.JSON.Receive(conn, &msg); err == nil {
		t.Fatal("unexpected finalization response")
	}
	if time.Since(start) > 200*time.Millisecond {
		t.Fatal("finalization extended the parent deadline")
	}
}
