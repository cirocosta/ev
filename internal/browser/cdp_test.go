package browser

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"strings"
	"sync"
	"testing"
	"time"
)

func pipeCDP(t *testing.T, handlers ...func(cdpEvent)) (*cdpConn, *os.File, *os.File) {
	t.Helper()
	input, serverWrite, e := os.Pipe()
	if e != nil {
		t.Fatal(e)
	}
	serverRead, output, e := os.Pipe()
	if e != nil {
		t.Fatal(e)
	}
	var handler func(cdpEvent)
	if len(handlers) > 0 {
		handler = handlers[0]
	}
	c := newCDP(input, output, handler)
	t.Cleanup(func() { _ = c.close(); _ = serverWrite.Close(); _ = serverRead.Close() })
	return c, serverRead, serverWrite
}

func TestCDPConcurrent(t *testing.T) {
	c, r, w := pipeCDP(t)
	go func() {
		rd := bufio.NewReader(r)
		for i := 0; i < 40; i++ {
			frame, e := rd.ReadBytes(0)
			if e != nil {
				return
			}
			var req struct {
				ID uint64 `json:"id"`
			}
			_ = json.Unmarshal(frame[:len(frame)-1], &req)
			_, _ = fmt.Fprintf(w, "{\"id\":%d,\"result\":{\"value\":%d}}\x00", req.ID, req.ID)
		}
	}()
	var wg sync.WaitGroup
	for i := 0; i < 40; i++ {
		wg.Go(func() {
			ctx, cancel := context.WithTimeout(context.Background(), time.Second)
			defer cancel()
			var out struct{ Value uint64 }
			if e := c.call(ctx, "session", "test", nil, &out); e != nil {
				t.Error(e)
			} else if out.Value == 0 {
				t.Error("missing result")
			}
		})
	}
	wg.Wait()
}

func TestCDPFramingFailures(t *testing.T) {
	for _, tc := range []struct{ name, data string }{{"malformed", "oops\x00"}, {"oversized", strings.Repeat("x", maxCDPFrame+1)}, {"eof", ""}, {"partial", "{"}} {
		t.Run(tc.name, func(t *testing.T) {
			c, _, w := pipeCDP(t)
			go func() { _, _ = io.WriteString(w, tc.data); _ = w.Close() }()
			select {
			case <-c.done:
			case <-time.After(time.Second):
				t.Fatal("reader stuck")
			}
			var fatal transportError
			if !errors.As(c.err(), &fatal) {
				t.Fatalf("not transport error: %v", c.err())
			}
			firstClose := c.close()
			secondClose := c.close()
			if firstClose != nil || secondClose != nil {
				t.Fatal("close not idempotent")
			}
		})
	}
}

func TestCDPCancelBeforeWriter(t *testing.T) {
	c, _, _ := pipeCDP(t)
	<-c.writer
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Millisecond)
	defer cancel()
	if e := c.call(ctx, "", "test", nil, nil); !errors.Is(e, context.DeadlineExceeded) {
		t.Fatal(e)
	}
	c.writer <- struct{}{}
	if c.err() != nil {
		t.Fatal("queued cancellation poisoned transport")
	}
	ctx2, cancel2 := context.WithCancel(context.Background())
	cancel2()
	if e := c.call(ctx2, "", "test", nil, nil); !errors.Is(e, context.Canceled) {
		t.Fatal(e)
	}
	if c.next != 0 {
		t.Fatal("canceled request registered")
	}
}

func TestCDPBlockedWriteCancellation(t *testing.T) {
	c, _, _ := pipeCDP(t)
	ctx, cancel := context.WithTimeout(context.Background(), 100*time.Millisecond)
	defer cancel()
	started := time.Now()
	e := c.call(ctx, "", "large", strings.Repeat("x", 128<<10), nil)
	var fatal transportError
	if !errors.As(e, &fatal) {
		t.Fatalf("expected fatal cancellation: %v", e)
	}
	if !errors.Is(e, context.DeadlineExceeded) {
		t.Fatalf("write deadline lost context identity: %v", e)
	}
	if time.Since(started) > time.Second {
		t.Fatal("write did not unblock")
	}
}

func TestCDPIssuedCancellation(t *testing.T) {
	c, r, _ := pipeCDP(t)
	go func() { _, _ = bufio.NewReader(r).ReadBytes(0) }()
	ctx, cancel := context.WithTimeout(context.Background(), 20*time.Millisecond)
	defer cancel()
	if e := c.call(ctx, "", "test", nil, nil); !errors.Is(e, context.DeadlineExceeded) {
		t.Fatal(e)
	}
	if c.err() == nil {
		t.Fatal("issued cancellation left connection live")
	}
}

func TestCDPUnknownIDAndProtocolError(t *testing.T) {
	c, r, w := pipeCDP(t)
	go func() {
		_, _ = bufio.NewReader(r).ReadBytes(0)
		_, _ = io.WriteString(
			w,
			"{\"id\":999,\"result\":{}}\x00{\"id\":1,\"error\":{\"code\":-1,\"message\":\"bad\"}}\x00",
		)
	}()
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	if e := c.call(ctx, "", "bad", nil, nil); e == nil {
		t.Fatal("missing protocol error")
	}
	if c.err() != nil {
		t.Fatal("protocol error poisoned connection")
	}
}

func TestCDPEventChunksAndOwnedReply(t *testing.T) {
	events := make(chan cdpEvent, 1)
	c, r, w := pipeCDP(t, func(e cdpEvent) { events <- e })
	go func() {
		_, _ = bufio.NewReader(r).ReadBytes(0)
		for _, chunk := range []string{"{\"method\":\"Page.event\",\"sessionId\":\"tab\",\"params\":{\"x\":1}}", "\x00{\"id\":1,\"result\":{\"value\":7}}\x00"} {
			_, _ = io.WriteString(w, chunk)
		}
	}()
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	var result struct{ Value int }
	if err := c.call(ctx, "tab", "test", nil, &result); err != nil {
		t.Fatal(err)
	}
	if result.Value != 7 {
		t.Fatal(result)
	}
	select {
	case e := <-events:
		if e.SessionID != "tab" || string(e.Params) != "{\"x\":1}" {
			t.Fatal(e)
		}
	case <-ctx.Done():
		t.Fatal(ctx.Err())
	}
}

func TestCDPPendingEOF(t *testing.T) {
	c, r, w := pipeCDP(t)
	go func() { _, _ = bufio.NewReader(r).ReadBytes(0); _ = w.Close() }()
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	var out struct{ Value int }
	out.Value = 42
	if err := c.call(ctx, "", "test", nil, &out); !errors.Is(err, io.EOF) {
		t.Fatal(err)
	}
	if out.Value != 42 {
		t.Fatal("reader mutated caller memory")
	}
	first := c.err()
	if err := c.call(ctx, "", "test", nil, nil); err != first {
		t.Fatalf("unstable error: %v %v", first, err)
	}
}

func TestCDPRejectsOversizedOutgoingFrameWithoutSending(t *testing.T) {
	c, input, output := pipeCDP(t)
	ctx, cancel := context.WithTimeout(t.Context(), 100*time.Millisecond)
	defer cancel()
	err := c.call(ctx, "", "large", strings.Repeat("x", maxCDPFrame), nil)
	if err == nil || !strings.Contains(err.Error(), "frame exceeds") {
		t.Fatalf("want frame-size error: %v", err)
	}
	if c.err() != nil {
		t.Fatalf("oversized local request retired connection: %v", c.err())
	}
	_ = input.SetReadDeadline(time.Now().Add(10 * time.Millisecond))
	var b [1]byte
	if n, _ := input.Read(b[:]); n != 0 {
		t.Fatal("oversized request emitted bytes")
	}
	_ = input.SetReadDeadline(time.Time{})
	go func() {
		_, _ = bufio.NewReader(input).ReadBytes(0)
		_, _ = io.WriteString(output, "{\"id\":2,\"result\":{}}\x00")
	}()
	if err := c.call(t.Context(), "", "small", nil, nil); err != nil {
		t.Fatal(err)
	}
}

func TestCDPDropsOversizedFrames(t *testing.T) {
	events := make(chan string, 4)
	c, r, w := pipeCDP(t, func(e cdpEvent) { events <- e.Method })
	go func() {
		rd := bufio.NewReader(r)
		for {
			frame, err := rd.ReadBytes(0)
			if err != nil {
				return
			}
			var req struct {
				ID     uint64 `json:"id"`
				Method string `json:"method"`
			}
			_ = json.Unmarshal(frame[:len(frame)-1], &req)
			if req.Method == "huge" {
				// a huge event, then a huge reply, as a hostile page can cause.
				_, _ = fmt.Fprintf(
					w,
					`{"method":"Runtime.consoleAPICalled","params":{"x":"%s"}}`+"\x00",
					strings.Repeat("x", maxCDPFrame),
				)
				_, _ = fmt.Fprintf(
					w,
					`{"id":%d,"result":{"x":"%s"}}`+"\x00",
					req.ID,
					strings.Repeat("x", maxCDPFrame),
				)
				continue
			}
			_, _ = fmt.Fprintf(
				w,
				`{"method":"after"}`+"\x00"+`{"id":%d,"result":{"value":1}}`+"\x00",
				req.ID,
			)
		}
	}()
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	if err := c.call(
		ctx,
		"",
		"huge",
		nil,
		nil,
	); err == nil ||
		!strings.Contains(err.Error(), "exceeds 16 MiB") {
		t.Fatalf("oversized reply: %v", err)
	}
	var out struct{ Value int }
	if err := c.call(ctx, "", "small", nil, &out); err != nil || out.Value != 1 {
		t.Fatalf("connection lost after an oversized frame: %v %v", out, err)
	}
	if method := <-events; method != "after" {
		t.Fatalf("oversized event delivered: %s", method)
	}
}
