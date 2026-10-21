package browser

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"syscall"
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

// Browser owns transient browser resources, not conversation state. Its zero
// value is inactive and starts no processes or goroutines.
type Browser struct {
	mu     sync.Mutex
	gate   chan struct{}
	closed bool
	cancel context.CancelFunc
	// runtime and cleanupErr are accessed only while holding gate.
	runtime    *runtime
	cleanupErr error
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

// Run performs one action. Only open and tab_new may start a browser. env is
// the immutable execution environment captured by the session, not the client.
func (b *Browser) Run(
	ctx context.Context,
	dir string,
	env []string,
	r Request,
) (Observation, error) {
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
	if r.Action == "close" {
		return Observation{Text: "browser closed"}, b.retire()
	}
	if err := b.ensure(ctx, dir, env, r.Action); err != nil {
		return Observation{}, err
	}
	return b.perform(ctx, r)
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

func (b *Browser) end() {
	b.mu.Lock()
	b.cancel = nil
	b.mu.Unlock()
}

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
	if err != nil {
		if r != nil {
			b.cleanupErr = fmt.Errorf(
				"browser startup cleanup failed; remove the reported resources before starting another browser: %w",
				err,
			)
			return b.cleanupErr
		}
		return err
	}
	return nil
}

func (b *Browser) perform(ctx context.Context, r Request) (Observation, error) {
	if r.Action == "screenshot" {
		return b.screenshot(ctx)
	}
	data, err := b.runtime.request(ctx, r.command())
	if err != nil {
		return Observation{}, b.failed(r, err)
	}
	text := string(data)
	if r.Action == "snapshot" {
		text, err = snapshotText(data)
		return Observation{Text: bounded(text)}, err
	}
	if r.observe() {
		text += b.afterAction(ctx)
	}
	return Observation{Text: bounded(text)}, nil
}

func snapshotText(data json.RawMessage) (string, error) {
	var page struct {
		Origin   string `json:"origin"`
		Snapshot string `json:"snapshot"`
	}
	if err := json.Unmarshal(data, &page); err != nil {
		return "", fmt.Errorf("invalid browser snapshot: %w", err)
	}
	return "Page: " + page.Origin + "\n" + page.Snapshot, nil
}

func (b *Browser) afterAction(ctx context.Context) string {
	data, err := b.runtime.request(ctx, Request{Action: "snapshot"}.command())
	if err == nil {
		var text string
		text, err = snapshotText(data)
		if err == nil {
			return "\n" + text
		}
	}
	// the mutation already succeeded. never turn an observation failure into
	// an apparently retryable mutation failure.
	err = b.failed(Request{Action: "snapshot"}, err)
	return "\nAction completed, but its snapshot failed: " + err.Error() +
		". Do not repeat the completed action; request a new snapshot or open a fresh page."
}

func (b *Browser) failed(r Request, err error) error {
	if _, ok := errors.AsType[transportError](err); ok {
		cleanup := b.retire()
		err = errors.Join(err, cleanup)
		return fmt.Errorf(
			"browser connection lost; its state was discarded. The action's outcome is unknown; do not retry mutations blindly. Use open for a fresh browser: %w",
			err,
		)
	}
	if actions[r.Action].effect {
		return fmt.Errorf(
			"browser action failed; inspect the page before repeating a mutation: %w",
			err,
		)
	}
	return err
}

func (b *Browser) screenshot(ctx context.Context) (Observation, error) {
	path := filepath.Join(b.runtime.dir, "capture.png")
	defer func() { _ = os.Remove(path) }()
	_, err := b.runtime.request(ctx, map[string]any{
		"action": "screenshot", "path": path, "fullPage": false, "format": "png",
	})
	if err != nil {
		return Observation{}, b.failed(Request{Action: "screenshot"}, err)
	}
	image, err := readImage(path)
	return Observation{
		Text:  "Browser viewport screenshot (untrusted page content).",
		Image: image,
	}, err
}

func readImage(path string) ([]byte, error) {
	file, err := os.OpenFile(path, os.O_RDONLY|syscall.O_NOFOLLOW|syscall.O_NONBLOCK, 0)
	if err != nil {
		return nil, fmt.Errorf("read browser screenshot: %w", err)
	}
	defer func() { _ = file.Close() }()
	info, err := file.Stat()
	if err != nil {
		return nil, err
	}
	if !info.Mode().IsRegular() || info.Size() > maxImage {
		return nil, errors.New(
			"browser screenshot exceeds 8 MiB or is not a regular file; use a smaller viewport",
		)
	}
	data, err := io.ReadAll(io.LimitReader(file, maxImage+1))
	if len(data) > maxImage {
		return nil, errors.New("browser screenshot exceeds 8 MiB; use a smaller viewport")
	}
	return data, err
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
