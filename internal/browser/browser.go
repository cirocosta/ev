package browser

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"sync"
	"time"
	"unicode/utf8"
)

const (
	maxObservation = 32 << 10
	maxImage       = 8 << 20
)

// Observation contains text and, only for an explicit screenshot, image bytes.
// The caller stores Image in the session's existing blob store.
type Observation struct {
	Text  string
	Image []byte
}

// Browser owns transient resources, not conversation state. Its zero value is
// inactive and starts no processes or goroutines.
type Browser struct {
	mu     sync.Mutex
	gate   chan struct{}
	closed bool
	cancel context.CancelFunc
	// only the action owner accesses these fields.
	runtime    *runtime
	cleanupErr error
	nextRef    uint64
}

func (b *Browser) acquire(ctx context.Context) error {
	b.mu.Lock()
	if b.closed {
		b.mu.Unlock()
		return errors.New("the browser owner is closed; start a new session")
	}
	if b.gate == nil {
		b.gate = make(chan struct{}, 1)
	}
	gate := b.gate
	b.mu.Unlock()
	select {
	case gate <- struct{}{}:
		return nil
	case <-ctx.Done():
		return ctx.Err()
	}
}

// Run performs one bounded action using the session's captured directory and
// environment. Only open and tab_new may start Chrome.
func (b *Browser) Run(
	ctx context.Context,
	dir string,
	env []string,
	q Request,
) (Observation, error) {
	// direct Go callers receive the same validation as tool JSON callers.
	data, err := json.Marshal(q)
	if err != nil {
		return Observation{}, err
	}
	if _, err = Parse(data); err != nil {
		return Observation{}, err
	}
	if err := b.acquire(ctx); err != nil {
		return Observation{}, err
	}
	defer func() { <-b.gate }()
	ctx, cancel := context.WithTimeout(ctx, 45*time.Second)
	defer cancel()
	if err := b.begin(ctx, cancel); err != nil {
		return Observation{}, err
	}
	defer b.end()
	if q.Action == "close" {
		return Observation{Text: "browser closed"}, b.retire()
	}
	if err := b.ensure(ctx, dir, env, q.Action); err != nil {
		return Observation{}, err
	}
	return b.perform(ctx, q)
}

func (b *Browser) begin(ctx context.Context, cancel context.CancelFunc) error {
	b.mu.Lock()
	defer b.mu.Unlock()
	if b.closed {
		return errors.New("the browser owner is closed; start a new session")
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	b.cancel = cancel
	return nil
}
func (b *Browser) end() { b.mu.Lock(); b.cancel = nil; b.mu.Unlock() }
func (b *Browser) ensure(ctx context.Context, dir string, env []string, action string) error {
	if b.cleanupErr != nil {
		return b.cleanupErr
	}
	if b.runtime != nil {
		return nil
	}
	if action != "open" && action != "tab_new" {
		return errors.New("no browser is open; use browser action=open first")
	}
	r, err := startRuntime(ctx, dir, env)
	b.runtime = r
	if err == nil {
		r.nextRef = &b.nextRef
		return nil
	}
	if r != nil {
		b.cleanupErr = fmt.Errorf(
			"browser startup cleanup failed; remove the reported resources before starting another browser: %w",
			err,
		)
		return b.cleanupErr
	}
	return err
}

func (b *Browser) perform(ctx context.Context, q Request) (Observation, error) {
	observation, err := b.runtime.execute(ctx, q)
	if err != nil {
		if _, completed := errors.AsType[completedError](err); completed {
			return Observation{Text: completedWarning(b.followupFailure(err))}, nil
		}
		return Observation{}, b.failed(q, err)
	}
	if q.observe() {
		text, err := b.runtime.snapshot(ctx, b.runtime.active, "", false)
		if err != nil {
			observation.Text = completedWarning(b.followupFailure(err)) + "\n" + observation.Text
		} else {
			observation.Text += "\n" + text
		}
	}
	observation.Text = bounded(observation.Text)
	return observation, nil
}

func completedWarning(err error) string {
	return bounded(
		"Action completed, but its follow-up observation failed. Do not repeat the completed action; request a new snapshot or open a fresh page. Details: " + err.Error(),
	)
}

func (b *Browser) followupFailure(err error) error {
	if connectionFailure(err) {
		return errors.Join(err, b.retire())
	}
	return err
}

func (b *Browser) failed(q Request, err error) error {
	if connectionFailure(err) {
		err = errors.Join(err, b.retire())
		return fmt.Errorf(
			"browser connection lost or interrupted; its state was discarded. The action's outcome is unknown; do not retry mutations blindly. Use open for a fresh browser: %w",
			err,
		)
	}
	if actions[q.Action].effect {
		return fmt.Errorf(
			"browser action failed; inspect the page before repeating a mutation: %w",
			err,
		)
	}
	return err
}

func connectionFailure(err error) bool {
	if _, local := errors.AsType[conditionTimeoutError](err); local {
		return false
	}
	_, transport := errors.AsType[transportError](err)
	return transport || errors.Is(err, context.Canceled) || errors.Is(err, context.DeadlineExceeded)
}

func (b *Browser) retire() error {
	if b.runtime == nil {
		return nil
	}
	if err := b.runtime.close(); err != nil {
		b.cleanupErr = fmt.Errorf(
			"browser cleanup failed; do not start another browser until these resources are removed: %w",
			err,
		)
		return b.cleanupErr
	}
	b.runtime = nil
	return nil
}

// Close cancels issued work, waits for retirement, and refuses later calls.
// An unused browser closes without allocating a gate or touching the disk.
func (b *Browser) Close() error {
	b.mu.Lock()
	b.closed = true
	if b.cancel != nil {
		b.cancel()
	}
	gate := b.gate
	b.mu.Unlock()
	if gate == nil {
		return nil
	}
	gate <- struct{}{}
	defer func() { <-gate }()
	return b.retire()
}

func bounded(text string) string {
	if len(text) <= maxObservation {
		return text
	}
	end := maxObservation - 100
	for !utf8.RuneStart(text[end]) {
		end--
	}
	return strings.TrimSpace(
		text[:end],
	) + "\n[observation truncated; scope the next snapshot/read with selector]"
}
