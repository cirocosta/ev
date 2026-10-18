package client

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"strings"
	"time"

	"github.com/cirocosta/gx/internal/event"
)

const (
	maxEventBytes = 32 << 20
	// silence is how long a stream may stay quiet, keep-alives included,
	// before the client treats the connection as lost.
	silence = 45 * time.Second
)

// Connection notices that Follow reports to its handler. They are not
// session events.
const (
	TypeLost     = "connection.lost"
	TypeRestored = "connection.restored"
)

// FollowOptions select a session stream.
type FollowOptions struct {
	Session string
	Client  string
	// Claim takes control of the session when the stream starts.
	Claim bool
	// After is the last sequence number the caller has.
	After uint64
}

// Follow delivers the events of a session to handle, reconnecting with the
// last delivered sequence number after the connection drops, until ctx
// ends or handle returns an error. Each connection starts with the
// persisted events the caller lacks and a live frame.
func (c *Client) Follow(
	ctx context.Context,
	o FollowOptions,
	handle func(event.Event) error,
) error {
	f := &follower{options: o, handle: handle, delay: firstDelay}
	for {
		err := c.follow(ctx, &f.options, f.deliver)
		if done, err := f.done(ctx, err); done {
			return err
		}
		if err := f.disconnected(); err != nil {
			return err
		}
		if err := f.wait(ctx); err != nil {
			return err
		}
	}
}

const firstDelay = 200 * time.Millisecond

// follower is the state of Follow across connections.
type follower struct {
	options FollowOptions
	handle  func(event.Event) error
	lost    bool
	failed  error
	delay   time.Duration
}

func (f *follower) emit(e event.Event) error {
	f.failed = f.handle(e)
	return f.failed
}

func (f *follower) deliver(e event.Event) error {
	if f.lost {
		f.lost = false
		if err := f.emit(event.Event{Type: TypeRestored, Time: time.Now()}); err != nil {
			return err
		}
	}
	f.delay = firstDelay
	return f.emit(e)
}

// done reports whether following ends after a connection ended with err.
func (f *follower) done(ctx context.Context, err error) (bool, error) {
	var refused *Error
	switch {
	case f.failed != nil:
		return true, f.failed
	case ctx.Err() != nil:
		return true, ctx.Err()
	case errors.As(err, &refused):
		return true, err
	}
	return false, nil
}

func (f *follower) disconnected() error {
	if f.lost {
		return nil
	}
	f.lost = true
	return f.emit(event.Event{Type: TypeLost, Time: time.Now()})
}

func (f *follower) wait(ctx context.Context) error {
	select {
	case <-time.After(f.delay):
	case <-ctx.Done():
		return ctx.Err()
	}
	f.delay = min(2*f.delay, 5*time.Second)
	return nil
}

// follow runs one connection. It returns when the stream ends.
func (c *Client) follow(
	ctx context.Context,
	o *FollowOptions,
	handle func(event.Event) error,
) error {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	path := fmt.Sprintf("/v1/sessions/%s/events?after=%d&client=%s", o.Session, o.After, o.Client)
	if o.Claim {
		path += "&claim=1"
	}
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
	return readEvents(response.Body, func(e event.Event) error {
		watchdog.Reset(silence)
		if e.Seq != 0 {
			if e.Seq != o.After+1 {
				return fmt.Errorf("event %d after %d", e.Seq, o.After)
			}
			o.After = e.Seq
		}
		return handle(e)
	}, func() { watchdog.Reset(silence) })
}

// readEvents parses a server-sent event stream; only data lines matter.
// alive is called for every line, keep-alive comments included.
func readEvents(r io.Reader, handle func(event.Event) error, alive func()) error {
	scanner := bufio.NewScanner(r)
	scanner.Buffer(nil, maxEventBytes)
	var data strings.Builder
	for scanner.Scan() {
		alive()
		e, ok, err := decodeLine(scanner.Text(), &data)
		if err != nil {
			return err
		}
		if !ok {
			continue
		}
		if err := handle(e); err != nil {
			return err
		}
	}
	if err := scanner.Err(); err != nil {
		return err
	}
	return io.ErrUnexpectedEOF
}

// decodeLine adds one line to the event in data and returns the event once
// a blank line completes it.
func decodeLine(line string, data *strings.Builder) (event.Event, bool, error) {
	if payload, ok := strings.CutPrefix(line, "data: "); ok {
		data.WriteString(payload)
		return event.Event{}, false, nil
	}
	if line != "" || data.Len() == 0 {
		return event.Event{}, false, nil
	}
	var e event.Event
	err := json.Unmarshal([]byte(data.String()), &e)
	data.Reset()
	return e, err == nil, err
}
