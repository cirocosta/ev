// Package browser controls a session-owned Chrome browser.
package browser

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"sync"
	"time"
)

const maxCDPFrame = 16 << 20

type transportError struct{ err error }

func (e transportError) Error() string { return "browser transport: " + e.err.Error() }
func (e transportError) Unwrap() error { return e.err }

type cdpEvent struct {
	Method    string          `json:"method"`
	SessionID string          `json:"sessionId"`
	Params    json.RawMessage `json:"params"`
}
type cdpReply struct {
	ID     uint64          `json:"id"`
	Result json.RawMessage `json:"result"`
	Error  *struct {
		Code    int    `json:"code"`
		Message string `json:"message"`
	} `json:"error"`
	cdpEvent
}
type cdpConn struct {
	input, output *os.File
	handler       func(cdpEvent)
	mu            sync.Mutex
	failure       error
	next          uint64
	pending       map[uint64]chan cdpReply
	writer        chan struct{}
	done          chan struct{}
}

func newCDP(input, output *os.File, handler func(cdpEvent)) *cdpConn {
	c := &cdpConn{
		input:   input,
		output:  output,
		handler: handler,
		pending: make(map[uint64]chan cdpReply),
		writer:  make(chan struct{}, 1),
		done:    make(chan struct{}),
	}
	c.writer <- struct{}{}
	go c.read()
	return c
}
func (c *cdpConn) err() error { c.mu.Lock(); defer c.mu.Unlock(); return c.failure }
func (c *cdpConn) fail(err error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.failure != nil {
		return
	}
	c.failure = transportError{err}
	close(c.done)
	_ = c.input.Close()
	_ = c.output.Close()
	c.pending = nil
}
func (c *cdpConn) close() error { c.fail(errors.New("connection closed")); return nil }
func (c *cdpConn) read() {
	reader := bufio.NewReaderSize(c.input, 64<<10)
	for {
		frame, err := readCDPFrame(reader)
		if err != nil {
			c.fail(err)
			return
		}
		var reply cdpReply
		if err := json.Unmarshal(frame, &reply); err != nil {
			c.fail(fmt.Errorf("invalid CDP frame: %w", err))
			return
		}
		c.deliver(reply)
	}
}

func readCDPFrame(r *bufio.Reader) ([]byte, error) {
	var frame []byte
	for {
		part, err := r.ReadSlice(0)
		if len(frame)+len(part) > maxCDPFrame {
			return nil, errors.New("CDP frame exceeds 16 MiB")
		}
		frame = append(frame, part...)
		if err == nil {
			return frame[:len(frame)-1], nil
		}
		if !errors.Is(err, bufio.ErrBufferFull) {
			return nil, err
		}
	}
}

func (c *cdpConn) deliver(reply cdpReply) {
	if reply.ID == 0 {
		if reply.Method != "" && c.handler != nil {
			c.handler(reply.cdpEvent)
		}
		return
	}
	c.mu.Lock()
	ch := c.pending[reply.ID]
	delete(c.pending, reply.ID)
	c.mu.Unlock()
	if ch != nil {
		ch <- reply
	}
}

func (c *cdpConn) register() (uint64, chan cdpReply, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.failure != nil {
		return 0, nil, c.failure
	}
	c.next++
	ch := make(chan cdpReply, 1)
	c.pending[c.next] = ch
	return c.next, ch, nil
}

func (c *cdpConn) call(ctx context.Context, sessionID, method string, params, out any) error {
	return c.request(ctx, sessionID, method, params, out, false)
}

// read-only predicates may outlive a local wait timeout, but cannot mutate the page.
func (c *cdpConn) evaluateReadOnly(
	ctx context.Context,
	sessionID, expression string,
	out any,
) error {
	params := map[string]any{
		"expression": expression, "returnByValue": true, "throwOnSideEffect": true,
	}
	if deadline, ok := ctx.Deadline(); ok {
		params["timeout"] = max(1, float64(time.Until(deadline))/float64(time.Millisecond))
	}
	return c.request(ctx, sessionID, "Runtime.evaluate", params, out, true)
}

func (c *cdpConn) request(
	ctx context.Context,
	sessionID, method string,
	params, out any,
	abandon bool,
) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-c.done:
		return c.err()
	case <-c.writer:
	}
	if err := ctx.Err(); err != nil {
		c.writer <- struct{}{}
		return err
	}
	id, ch, err := c.register()
	if err != nil {
		c.writer <- struct{}{}
		return err
	}
	data, err := encodeCDPRequest(id, sessionID, method, params)
	if err != nil {
		c.remove(id)
		c.writer <- struct{}{}
		return err
	}
	defer c.remove(id)
	err = c.write(ctx, append(data, 0))
	c.writer <- struct{}{}
	if err != nil {
		return err
	}
	return c.awaitReply(ctx, ch, out, abandon)
}

func (c *cdpConn) awaitReply(ctx context.Context, ch <-chan cdpReply, out any, abandon bool) error {
	select {
	case <-ctx.Done():
		// only a fully written, side-effect-checked evaluation may be abandoned.
		if abandon {
			return ctx.Err()
		}
		c.fail(ctx.Err())
		return c.err()
	case <-c.done:
		return c.err()
	case reply := <-ch:
		return decodeCDPReply(reply, out)
	}
}

func encodeCDPRequest(id uint64, session, method string, params any) ([]byte, error) {
	request := struct {
		ID      uint64 `json:"id"`
		Session string `json:"sessionId,omitempty"`
		Method  string `json:"method"`
		Params  any    `json:"params,omitempty"`
	}{id, session, method, params}
	data, err := json.Marshal(request)
	if err == nil && len(data) >= maxCDPFrame {
		return nil, errors.New("CDP frame exceeds 16 MiB")
	}
	return data, err
}

func (c *cdpConn) remove(id uint64) { c.mu.Lock(); delete(c.pending, id); c.mu.Unlock() }
func decodeCDPReply(reply cdpReply, out any) error {
	if reply.Error != nil {
		return fmt.Errorf("CDP error %d: %s", reply.Error.Code, reply.Error.Message)
	}
	if out == nil {
		return nil
	}
	return json.Unmarshal(reply.Result, out)
}

func (c *cdpConn) write(ctx context.Context, data []byte) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	// closing the pipe also interrupts writes on platforms without deadlines.
	stop := context.AfterFunc(ctx, func() { c.fail(ctx.Err()) })
	defer stop()
	deadline := time.Now().Add(30 * time.Second)
	if d, ok := ctx.Deadline(); ok && d.Before(deadline) {
		deadline = d
	}
	_ = c.output.SetWriteDeadline(deadline)
	timer := time.AfterFunc(time.Until(deadline), func() { c.fail(context.DeadlineExceeded) })
	defer timer.Stop()
	for len(data) > 0 {
		n, err := c.output.Write(data)
		if err != nil {
			c.fail(writeFailure(ctx, err))
			return c.err()
		}
		if n == 0 {
			c.fail(io.ErrShortWrite)
			return c.err()
		}
		data = data[n:]
	}
	return nil
}

func writeFailure(ctx context.Context, err error) error {
	if cause := ctx.Err(); cause != nil {
		return cause
	}
	// the pipe deadline can fire just before the context's timer is scheduled.
	if errors.Is(err, os.ErrDeadlineExceeded) {
		return context.DeadlineExceeded
	}
	return err
}
