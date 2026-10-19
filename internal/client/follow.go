package client

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

const (
	firstDelay = 200 * time.Millisecond
	maxDelay   = 5 * time.Second
	// silence is how long a stream may stay quiet, keep-alives included,
	// before the client treats the connection as lost.
	silence = 45 * time.Second
)

// FollowOptions select a session stream.
type FollowOptions struct {
	Session string
	// Claim takes control of the session when the first connection
	// starts. Reconnections do not claim, so that a client that lost its
	// connection does not take control back from another one.
	Claim bool
	// After is the last sequence number the caller has.
	After uint64
	// OnConnection reports a lost connection (false) and its return
	// (true). It may be nil.
	OnConnection func(up bool)
}

// Follow delivers the events of a session to handle, reconnecting with the
// last delivered sequence number after the connection drops, until ctx
// ends, the server refuses the stream, or handle returns an error. Each
// connection starts with the persisted events the caller lacks and a live
// frame.
func (c *Client) Follow(
	ctx context.Context,
	o FollowOptions,
	handle func(event.Event) error,
) error {
	f := &follower{options: o, handle: handle, delay: firstDelay}
	for {
		err := c.follow(ctx, &f.options, f.deliver)
		var refused *Error
		switch {
		case f.failed != nil:
			return f.failed
		case ctx.Err() != nil:
			return ctx.Err()
		case errors.As(err, &refused):
			return err
		}
		f.notify(false)
		select {
		case <-time.After(f.delay):
		case <-ctx.Done():
			return ctx.Err()
		}
		f.delay = min(2*f.delay, maxDelay)
	}
}

// follower is the state of Follow across connections.
type follower struct {
	options FollowOptions
	handle  func(event.Event) error
	lost    bool
	// seen is set once a connection delivered anything; a connection that
	// never came up was not lost.
	seen   bool
	failed error
	delay  time.Duration
}

func (f *follower) deliver(e event.Event) error {
	f.seen = true
	f.notify(true)
	f.delay = firstDelay
	if e.Type == event.TypeLive {
		f.options.Claim = false
	}
	f.failed = f.handle(e)
	return f.failed
}

// notify reports a change of the connection once.
func (f *follower) notify(up bool) {
	if f.lost != up || !f.seen {
		return
	}
	f.lost = !up
	if f.options.OnConnection != nil {
		f.options.OnConnection(up)
	}
}

// follow runs one connection. It returns when the stream ends.
func (c *Client) follow(
	ctx context.Context,
	o *FollowOptions,
	handle func(event.Event) error,
) error {
	path := fmt.Sprintf("/v1/sessions/%s/events?after=%d", o.Session, o.After)
	if o.Claim {
		path += "&claim=1"
	}
	return stream(ctx, c, path, func(e event.Event) error { return next(o, e, handle) })
}

// stream decodes the JSON values of one NDJSON stream into handle until
// the stream ends, ctx ends, handle fails, or nothing, keep-alives
// included, arrives for silence.
func stream[T any](ctx context.Context, c *Client, path string, handle func(T) error) error {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	request, err := c.request(ctx, http.MethodGet, path, nil)
	if err != nil {
		return err
	}
	response, err := c.stream.Do(request)
	if err != nil {
		return err
	}
	defer func() { _ = response.Body.Close() }()
	if response.StatusCode != http.StatusOK {
		data, _ := io.ReadAll(io.LimitReader(response.Body, maxResponse))
		return responseError(response.StatusCode, data)
	}
	watchdog := time.AfterFunc(silence, cancel)
	defer watchdog.Stop()
	decoder := json.NewDecoder(response.Body)
	for {
		var v T
		if err := decoder.Decode(&v); err != nil {
			return err
		}
		watchdog.Reset(silence)
		if err := handle(v); err != nil {
			return err
		}
	}
}

// next checks the sequence of e and hands it to handle; keep-alives only
// prove that the connection lives.
func next(o *FollowOptions, e event.Event, handle func(event.Event) error) error {
	if e.Type == event.TypePing {
		return nil
	}
	if e.Seq != 0 {
		if e.Seq != o.After+1 {
			return fmt.Errorf("event %d after %d", e.Seq, o.After)
		}
		o.After = e.Seq
	}
	return handle(e)
}
