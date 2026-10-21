package browser

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"sync"
	"testing"
	"time"
)

func TestInputKeyChords(t *testing.T) {
	tests := []struct {
		chord, key, code, text string
		modifiers, virtual     int
	}{
		{"Control+a", "a", "KeyA", "", 2, 65},
		{"Meta+Shift+a", "A", "KeyA", "", 12, 65},
		{"Alt+ArrowLeft", "ArrowLeft", "ArrowLeft", "", 1, 37},
		{"Enter", "Enter", "Enter", "\r", 0, 13},
		{"Control+Enter", "Enter", "Enter", "", 2, 13},
		{"Shift+Tab", "Tab", "Tab", "", 8, 9},
		{"Space", " ", "Space", " ", 0, 32},
		{"é", "é", "", "é", 0, 0},
		{"7", "7", "Digit7", "7", 0, 55},
	}
	for _, tt := range tests {
		t.Run(tt.chord, func(t *testing.T) {
			got, err := parseInputKey(tt.chord)
			if err != nil {
				t.Fatal(err)
			}
			if got.Key != tt.key || got.Code != tt.code || got.Text != tt.text ||
				got.Modifiers != tt.modifiers ||
				got.Virtual != tt.virtual {
				t.Fatalf(
					"got %+v; want key=%q code=%q text=%q modifiers=%d virtual=%d",
					got,
					tt.key,
					tt.code,
					tt.text,
					tt.modifiers,
					tt.virtual,
				)
			}
		})
	}
}

func TestInputKeyRejectsUnknownChord(t *testing.T) {
	for _, chord := range []string{"", "Hyper+a", "Control+", "MadeUpKey", "Control+ab"} {
		t.Run(chord, func(t *testing.T) {
			if _, err := parseInputKey(chord); err == nil {
				t.Fatalf("accepted %q", chord)
			}
		})
	}
}

func TestInputURLWildcard(t *testing.T) {
	for _, tt := range []struct {
		pattern, url string
		want         bool
	}{
		{"**/done", "https://example.test/path/done", true},
		{"**/done", "https://example.test/done?x=1", false},
		{"https://example.test/a?b=1", "https://example.test/a?b=1", true},
		{"https://example.test/a?b=1", "https://exampleXtest/ab=1", false},
		{"https://example.test/*", "https://example.test/a/b", true},
	} {
		t.Run(tt.pattern+tt.url, func(t *testing.T) {
			pattern, err := waitURLPattern(tt.pattern)
			if err != nil {
				t.Fatal(err)
			}
			if got := pattern.MatchString(tt.url); got != tt.want {
				t.Fatalf("match=%v; want %v", got, tt.want)
			}
		})
	}
}

func TestInputScrollDelta(t *testing.T) {
	for _, tt := range []struct {
		direction    string
		amount, x, y int
	}{
		{"up", 0, 0, -600}, {"down", 9, 0, 9}, {"left", 13, -13, 0}, {"right", 7, 7, 0},
	} {
		t.Run(tt.direction, func(t *testing.T) {
			x, y := scrollDelta(Request{Direction: tt.direction, Amount: tt.amount})
			if x != tt.x || y != tt.y {
				t.Fatalf("got (%d,%d); want (%d,%d)", x, y, tt.x, tt.y)
			}
		})
	}
}

func TestWaitInFlightTimeoutKeepsBrowser(t *testing.T) {
	release := make(chan struct{})
	unblock := sync.OnceFunc(func() { close(release) })
	defer unblock()
	started := make(chan struct{})
	r, _, _ := scriptedRuntime(t, func(method string, params json.RawMessage) (any, bool) {
		if method == "Runtime.evaluate" {
			var evaluation struct {
				ReadOnly bool `json:"throwOnSideEffect"`
				ByValue  bool `json:"returnByValue"`
			}
			if err := json.Unmarshal(
				params,
				&evaluation,
			); err != nil || !evaluation.ReadOnly ||
				!evaluation.ByValue {
				t.Error("abandonable evaluation must be side-effect-checked and return by value")
			}
			close(started)
			<-release
			return map[string]any{"result": map[string]any{"value": true}}, true
		}
		if method == "Test.after" {
			return map[string]any{"marker": "next"}, true
		}
		return standardResponse(method, params)
	})
	b := &Browser{runtime: r}
	ctx, cancel := context.WithTimeout(t.Context(), time.Second)
	defer cancel()
	_, err := b.Run(
		ctx,
		t.TempDir(),
		nil,
		Request{Action: "wait", Selector: "#absent", TimeoutMS: 30},
	)
	select {
	case <-started:
	default:
		t.Fatal("condition evaluation was not issued")
	}
	if !errors.Is(err, context.DeadlineExceeded) || connectionFailure(err) {
		t.Fatalf("want local condition timeout; got %v", err)
	}
	if b.runtime != r || r.cdp.err() != nil {
		t.Fatal("local condition timeout retired the browser")
	}
	if _, err := b.Run(ctx, t.TempDir(), nil, Request{Action: "console"}); err != nil {
		t.Fatalf("page cannot be inspected after condition timeout: %v", err)
	}
	r.cdp.mu.Lock()
	pending := len(r.cdp.pending)
	r.cdp.mu.Unlock()
	if pending != 0 {
		t.Fatalf("timed-out request retained: %d pending", pending)
	}
	unblock()
	var next struct{ Marker string }
	if err := r.cdp.call(
		ctx,
		"session",
		"Test.after",
		nil,
		&next,
	); err != nil ||
		next.Marker != "next" {
		t.Fatalf("late predicate reply corrupted next request: %+v, %v", next, err)
	}
}

func TestWaitInFlightParentCancellationRetiresBrowser(t *testing.T) {
	release := make(chan struct{})
	defer close(release)
	started := make(chan struct{})
	r, _, _ := scriptedRuntime(t, func(method string, params json.RawMessage) (any, bool) {
		if method == "Runtime.evaluate" {
			close(started)
			<-release
		}
		return standardResponse(method, params)
	})
	b := &Browser{runtime: r}
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	result := make(chan error, 1)
	go func() {
		_, err := b.Run(ctx, "", nil, Request{Action: "wait", Selector: "#absent", TimeoutMS: 5000})
		result <- err
	}()
	select {
	case <-started:
	case <-time.After(time.Second):
		t.Fatal("condition evaluation was not issued")
	}
	cancel()
	select {
	case err := <-result:
		if !errors.Is(err, context.Canceled) || !connectionFailure(err) || b.runtime != nil {
			t.Fatalf("parent cancellation must retire browser: %v", err)
		}
	case <-time.After(time.Second):
		t.Fatal("parent cancellation did not interrupt evaluation")
	}
}

func TestWaitInFlightTransportFailureRetiresBrowser(t *testing.T) {
	for _, cause := range []error{errors.New("lost CDP response"), context.DeadlineExceeded} {
		t.Run(cause.Error(), func(t *testing.T) {
			release := make(chan struct{})
			defer close(release)
			started := make(chan struct{})
			r, _, _ := scriptedRuntime(t, func(method string, params json.RawMessage) (any, bool) {
				if method == "Runtime.evaluate" {
					close(started)
					<-release
				}
				return standardResponse(method, params)
			})
			b := &Browser{runtime: r}
			ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
			defer cancel()
			result := make(chan error, 1)
			go func() {
				_, err := b.Run(
					ctx,
					"",
					nil,
					Request{Action: "wait", Selector: "#absent", TimeoutMS: 5000},
				)
				result <- err
			}()
			select {
			case <-started:
			case <-time.After(time.Second):
				t.Fatal("condition evaluation was not issued")
			}
			r.cdp.fail(cause)
			select {
			case err := <-result:
				if !errors.Is(err, cause) || !connectionFailure(err) || b.runtime != nil {
					t.Fatalf("transport failure must retire browser, preserving its cause: %v", err)
				}
				if ctx.Err() != nil {
					t.Fatal("parent expired before transport failure was handled")
				}
			case <-time.After(time.Second):
				t.Fatal("transport failure did not interrupt evaluation")
			}
		})
	}
}

func TestInputNativeLive(t *testing.T) {
	if os.Getenv("EV_BROWSER_INPUT_LIVE") == "" {
		t.Skip("set EV_BROWSER_INPUT_LIVE=1 to run installed Chrome input tests")
	}
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		_, _ = w.Write(
			[]byte(
				`<!doctype html><input id="name"><input id="locked" readonly><button id="disabled" disabled>Disabled</button>
<input id="number" type="number"><select id="choice"><option value="a">First</option><option value="b">Second</option></select>
<button id="button" onclick="document.querySelector('#status').textContent='clicked'">Click</button><p id="status">initial</p>
<button id="covered" style="position:fixed;left:0;top:400px;width:100px;height:40px">Covered</button>
<div style="position:fixed;left:0;top:400px;width:100px;height:40px;z-index:9">overlay</div>
<script>document.querySelector('#name').addEventListener('change',e=>document.querySelector('#status').textContent=e.target.value);</script>`,
			),
		)
	}))
	defer server.Close()
	ctx, cancel := context.WithTimeout(t.Context(), 30*time.Second)
	defer cancel()
	r, err := startRuntime(ctx, t.TempDir(), os.Environ())
	if err != nil {
		t.Fatal(err)
	}
	defer func() {
		if err := r.close(); err != nil {
			t.Error(err)
		}
	}()
	if err = r.navigate(ctx, r.active, server.URL); err != nil {
		t.Fatal(err)
	}
	p := r.active
	t.Run("unicode-and-empty-fill", func(t *testing.T) {
		for _, text := range []string{"Hello 世界 \"quoted\"", ""} {
			if _, err := r.fill(ctx, p, "#name", text); err != nil {
				t.Fatal(err)
			}
			var value string
			if err := r.evaluate(
				ctx,
				p,
				`function(){return document.querySelector('#name').value}`,
				nil,
				&value,
			); err != nil {
				t.Fatal(err)
			}
			if value != text {
				t.Fatalf("value=%q; want %q", value, text)
			}
		}
	})
	t.Run("sanitized-fill-is-not-success", func(t *testing.T) {
		if _, err := r.fill(ctx, p, "#number", "not-a-number"); err == nil {
			t.Fatal("reported success for a sanitized invalid number")
		}
		for _, value := range []string{"123", ""} {
			if _, err := r.fill(ctx, p, "#number", value); err != nil {
				t.Fatal(err)
			}
		}
	})
	t.Run("disabled-readonly-covered", func(t *testing.T) {
		if _, err := r.click(ctx, p, "#disabled"); err == nil {
			t.Error("clicked disabled button")
		}
		if _, err := r.click(ctx, p, "#covered"); err == nil {
			t.Error("clicked covered button")
		}
		if _, err := r.fill(ctx, p, "#locked", "bad"); err == nil {
			t.Error("filled read-only input")
		}
	})
	t.Run("select-text-and-value", func(t *testing.T) {
		for _, text := range []string{"Second", "a"} {
			if _, err := r.selectOption(ctx, p, "#choice", text); err != nil {
				t.Fatal(err)
			}
		}
		if _, err := r.selectOption(ctx, p, "#choice", "missing"); err == nil {
			t.Error("accepted missing option")
		}
	})
	t.Run("native-click-and-keys", func(t *testing.T) {
		if _, err := r.click(ctx, p, "#button"); err != nil {
			t.Fatal(err)
		}
		text := "clicked"
		if _, err := r.wait(ctx, p, Request{Text: &text, TimeoutMS: 1000}); err != nil {
			t.Fatal(err)
		}
		if _, err := r.click(ctx, p, "#name"); err != nil {
			t.Fatal(err)
		}
		if _, err := r.press(ctx, p, "Shift+a"); err != nil {
			t.Fatal(err)
		}
		var value string
		if err := r.evaluate(
			ctx,
			p,
			`function(){return document.querySelector('#name').value}`,
			nil,
			&value,
		); err != nil {
			t.Fatal(err)
		}
		if value != "A" {
			t.Fatalf("native typing value=%q", value)
		}
	})
	t.Run("wait-errors", func(t *testing.T) {
		_, err := r.wait(ctx, p, Request{Selector: "[", TimeoutMS: 500})
		if err == nil || errors.Is(err, context.DeadlineExceeded) {
			t.Fatalf("invalid selector must fail immediately, got %v", err)
		}
		_, err = r.wait(ctx, p, Request{Selector: "#absent", TimeoutMS: 50})
		if !errors.Is(err, context.DeadlineExceeded) {
			t.Fatalf("want timeout, got %v", err)
		}
		if _, err = r.wait(ctx, p, Request{URL: "**/", TimeoutMS: 500}); err != nil {
			t.Fatalf("URL wildcard did not match: %v", err)
		}
		_, err = r.wait(ctx, p, Request{URL: "**/missing", TimeoutMS: 50})
		if !errors.Is(err, context.DeadlineExceeded) {
			t.Fatalf("want URL timeout, got %v", err)
		}
	})
	t.Run("wait-rejects-page-side-effects", func(t *testing.T) {
		if err := r.evaluate(ctx, p, `function(){
		 globalThis.waitMutation=false;
		 document.querySelector=function(){globalThis.waitMutation=true;return null;};
		}`, nil, nil); err != nil {
			t.Fatal(err)
		}
		defer func() {
			_ = r.evaluate(ctx, p, `function(){delete document.querySelector}`, nil, nil)
		}()
		if _, err := r.wait(ctx, p, Request{Selector: "#absent", TimeoutMS: 500}); err == nil {
			t.Fatal("accepted a side-effecting predicate")
		}
		var mutated bool
		if err := r.evaluate(
			ctx,
			p,
			`function(){return globalThis.waitMutation}`,
			nil,
			&mutated,
		); err != nil {
			t.Fatal(err)
		}
		if mutated {
			t.Fatal("read-only wait executed page side effects")
		}
	})
}
