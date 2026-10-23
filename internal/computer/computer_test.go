package computer

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"image"
	"image/png"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

type fakeBackend struct {
	ws              []Window
	permission      Permissions
	permissionCalls int
	focusedErr      error
	heldValue       bool
	events          []input
	attempts        []input
	focusedHook     func() error
	receiverErr     error
	postHook        func(input) error
	captureHook     func() ([]byte, error)
	windowsHook     func() error
	focusCalls      int
}

func (f *fakeBackend) permissions() (Permissions, error) {
	f.permissionCalls++
	return f.permission, nil
}

func (f *fakeBackend) windows() ([]Window, error) {
	if f.windowsHook != nil {
		if err := f.windowsHook(); err != nil {
			return nil, err
		}
	}
	return append([]Window(nil), f.ws...), nil
}
func (f *fakeBackend) focus(context.Context, Window) error { f.focusCalls++; return nil }
func (f *fakeBackend) focused(context.Context, Window) error {
	if f.focusedHook != nil {
		return f.focusedHook()
	}
	return f.focusedErr
}
func (f *fakeBackend) receiver(context.Context, Window, Point) error { return f.receiverErr }
func (f *fakeBackend) bounds(_ context.Context, w Window, r Rect) error {
	for i := range f.ws {
		if f.ws[i].ID == w.ID {
			f.ws[i].Bounds = r
		}
	}
	return nil
}
func (f *fakeBackend) held() (bool, error) { return f.heldValue, nil }
func (f *fakeBackend) post(e input) error {
	f.attempts = append(f.attempts, e)
	if f.postHook != nil {
		if err := f.postHook(e); err != nil {
			return err
		}
	}
	f.events = append(f.events, e)
	return nil
}

func (f *fakeBackend) capture(context.Context, Window) ([]byte, error) {
	if f.captureHook != nil {
		return f.captureHook()
	}
	return fixturePNG(400, 300), nil
}

func fixturePNG(w, h int) []byte {
	var out bytes.Buffer
	_ = png.Encode(&out, image.NewRGBA(image.Rect(0, 0, w, h)))
	return out.Bytes()
}

func testComputer() (*Computer, *fakeBackend) {
	w := Window{
		ID:     42,
		PID:    123,
		Birth:  "123.456",
		App:    "fixture",
		Title:  "scratch",
		Bounds: Rect{100, 100, 400, 300},
		Alpha:  1,
	}
	b := &fakeBackend{ws: []Window{w}, permission: Permissions{true, true, true, true, true}}
	return &Computer{native: b, refs: map[string]Window{"w1": w}, focusedRef: "w1"}, b
}

func TestComputerRejectsStaleAndUnfocusedTargets(t *testing.T) {
	for _, change := range []string{"id", "pid", "birth", "title", "bounds", "closed", "focus", "held", "overlay", "outside"} {
		t.Run(change, func(t *testing.T) {
			c, b := testComputer()
			r := Request{Action: "click", Window: "w1", X: 10, Y: 10}
			switch change {
			case "id":
				b.ws[0].ID++
			case "pid":
				b.ws[0].PID++
			case "birth":
				b.ws[0].Birth = "reused"
			case "title":
				b.ws[0].Title = "other"
			case "bounds":
				b.ws[0].Bounds.X++
			case "closed":
				b.ws = nil
			case "focus":
				b.focusedErr = errors.New("other window")
			case "held":
				b.heldValue = true
			case "outside":
				r.X = 400
			case "overlay":
				cover := b.ws[0]
				cover.ID = 100
				cover.Layer = 10
				b.ws = append([]Window{cover}, b.ws...)
			}
			if _, err := c.Run(context.Background(), r); err == nil {
				t.Fatal("unsafe action accepted")
			}
			if len(b.events) > 0 {
				t.Fatalf("posted to unverified target: %+v", b.events)
			}
		})
	}
}

func TestComputerFocusStealAndCancellationReleaseInput(t *testing.T) {
	for _, kind := range []string{"focus", "cancel", "post_error", "release_error"} {
		t.Run(kind, func(t *testing.T) {
			c, b := testComputer()
			ctx, cancel := context.WithCancel(context.Background())
			defer cancel()
			b.postHook = func(e input) error {
				if e.kind == "key_down" {
					switch kind {
					case "focus":
						b.focusedErr = errors.New("focus stolen")
					case "cancel":
						cancel()
					case "post_error":
						return errors.New("uncertain native post")
					case "release_error":
						cancel()
					}
				}
				if kind == "release_error" && e.kind == "key_up" {
					return errors.New("release unavailable")
				}
				return nil
			}
			_, err := c.Run(ctx, Request{Action: "press", Window: "w1", Key: "Cmd+Shift+p"})
			if err == nil || !strings.Contains(err.Error(), "outcome may be partial") {
				t.Fatalf("missing uncertainty: %v", err)
			}
			if kind == "post_error" {
				if len(b.attempts) != 1 || len(b.events) != 0 {
					t.Fatalf("released unposted down: %+v", b.attempts)
				}
			} else if len(b.attempts) != 2 || b.attempts[0].kind != "key_down" || b.attempts[1].kind != "key_up" {
				t.Fatalf("cleanup: %+v", b.attempts)
			}
			if kind == "release_error" && !strings.Contains(err.Error(), "may remain held") {
				t.Fatal("release failure hidden")
			}
		})
	}
}

func TestComputerDragReleasesAtLastPosition(t *testing.T) {
	c, b := testComputer()
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	b.postHook = func(e input) error {
		if e.kind == "drag" {
			cancel()
		}
		return nil
	}
	_, err := c.Run(ctx, Request{Action: "drag", Window: "w1", X: 10, Y: 10, ToX: 100, ToY: 100})
	if err == nil {
		t.Fatal("missing cancellation")
	}
	last := b.events[len(b.events)-1]
	previous := b.events[len(b.events)-2]
	if last.kind != "up" || last.point != previous.point {
		t.Fatalf("release moved pointer from %+v to %+v", previous, last)
	}
}

func TestComputerGateIsSharedAndCancellable(t *testing.T) {
	c1, b1 := testComputer()
	c2, b2 := testComputer()
	entered := make(chan struct{})
	unblock := make(chan struct{})
	done := make(chan error, 1)
	b1.captureHook = func() ([]byte, error) { close(entered); <-unblock; return fixturePNG(400, 300), nil }
	go func() {
		_, err := c1.Run(context.Background(), Request{Action: "screenshot", Window: "w1"})
		done <- err
	}()
	<-entered
	ctx, cancel := context.WithTimeout(context.Background(), 25*time.Millisecond)
	defer cancel()
	if _, err := c2.Run(
		ctx,
		Request{Action: "diagnostics"},
	); !errors.Is(
		err,
		context.DeadlineExceeded,
	) {
		t.Fatalf("gate cancellation: %v", err)
	}
	if b2.permissionCalls != 0 {
		t.Fatal("second owner entered native backend while first owned gate")
	}
	close(unblock)
	if err := <-done; err != nil {
		t.Fatal(err)
	}
}

func TestComputerScreenshotRevalidatesAndStripsMetadata(t *testing.T) {
	c, b := testComputer()
	o, err := c.Run(context.Background(), Request{Action: "screenshot", Window: "w1"})
	if err != nil {
		t.Fatal(err)
	}
	if len(o.Image) == 0 || !strings.Contains(o.Text, `"pixels_per_point_x":1`) {
		t.Fatalf("screenshot: %+v", o)
	}
	b.captureHook = func() ([]byte, error) { b.ws[0].Bounds.X++; return fixturePNG(400, 300), nil }
	if o, err := c.Run(
		context.Background(),
		Request{Action: "screenshot", Window: "w1"},
	); err == nil ||
		len(o.Image) > 0 {
		t.Fatal("returned moved window image")
	}
	for _, data := range [][]byte{[]byte("not png"), fixturePNG(1, 1), fixturePNG(1, 8193)} {
		c, b = testComputer()
		b.captureHook = func() ([]byte, error) { return data, nil }
		if _, err := c.Run(
			context.Background(),
			Request{Action: "screenshot", Window: "w1"},
		); err == nil {
			t.Fatal("accepted invalid image or transform")
		}
	}
}

func TestComputerListsFreshSessionOwnedReferences(t *testing.T) {
	c, b := testComputer()
	old := c.refs["w1"]
	overlay := old
	overlay.ID = 100
	overlay.Layer = 10
	b.ws = append(b.ws, overlay)
	o, err := c.Run(context.Background(), Request{Action: "windows"})
	if err != nil {
		t.Fatal(err)
	}
	var out struct {
		Windows []struct {
			Ref string `json:"window"`
			Window
		} `json:"windows"`
	}
	if err := json.Unmarshal([]byte(o.Text), &out); err != nil {
		t.Fatal(err)
	}
	if len(out.Windows) != 1 || out.Windows[0].ID != 42 {
		t.Fatalf("discovery: %s", o.Text)
	}
	if _, err := c.target("w1"); err == nil {
		t.Fatal("old ref survived refresh")
	}
	other, _ := testComputer()
	if _, err := other.target(out.Windows[0].Ref); err == nil {
		t.Fatal("cross-session ref accepted")
	}
}

func TestComputerReadPermissionPreflightDoesNotPostEvents(t *testing.T) {
	for _, p := range []Permissions{{Supported: true}, {Supported: true, GUISession: true}, {Supported: true, GUISession: true, ScreenCapture: true}} {
		t.Run("permissions", func(t *testing.T) {
			c, b := testComputer()
			b.permission = p
			if _, err := c.Run(context.Background(), Request{Action: "diagnostics"}); err != nil {
				t.Fatal(err)
			}
			if _, err := c.Run(
				context.Background(),
				Request{Action: "click", Window: "w1", X: 1, Y: 1},
			); err == nil {
				t.Fatal("missing permissions accepted")
			}
			if len(b.events) > 0 || b.focusCalls > 0 {
				t.Fatal("permission preflight caused effect")
			}
		})
	}
}

func TestComputerGateRetainedThroughCleanup(t *testing.T) {
	c, b := testComputer()
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	releasing := make(chan struct{})
	release := make(chan struct{})
	done := make(chan error, 1)
	b.postHook = func(e input) error {
		if e.kind == "key_down" {
			cancel()
		}
		if e.kind == "key_up" {
			close(releasing)
			<-release
		}
		return nil
	}
	go func() { _, err := c.Run(ctx, Request{Action: "press", Window: "w1", Key: "Cmd+p"}); done <- err }()
	<-releasing
	other, native := testComputer()
	var entered atomic.Bool
	native.windowsHook = func() error { entered.Store(true); return nil }
	nextCtx, nextCancel := context.WithTimeout(context.Background(), 20*time.Millisecond)
	defer nextCancel()
	if _, err := other.Run(
		nextCtx,
		Request{Action: "windows"},
	); !errors.Is(
		err,
		context.DeadlineExceeded,
	) {
		t.Fatalf("cleanup gate: %v", err)
	}
	if entered.Load() {
		t.Fatal("gate released before cleanup")
	}
	close(release)
	if err := <-done; err == nil {
		t.Fatal("lost cancellation")
	}
}

func TestComputerCancellationDuringVerificationPostsNothing(t *testing.T) {
	for _, phase := range []string{"focus", "hit"} {
		t.Run(phase, func(t *testing.T) {
			c, b := testComputer()
			ctx, cancel := context.WithCancel(context.Background())
			defer cancel()
			if phase == "focus" {
				b.focusedHook = func() error { cancel(); return nil }
			} else {
				calls := 0
				b.windowsHook = func() error {
					calls++
					if calls == 3 {
						cancel()
					}
					return nil
				}
			}
			if _, err := c.Run(
				ctx,
				Request{Action: "click", Window: "w1", X: 10, Y: 10},
			); err == nil {
				t.Fatal("cancellation lost")
			}
			if len(b.attempts) != 0 {
				t.Fatalf("posted after verification canceled: %+v", b.attempts)
			}
		})
	}
}

func TestComputerFailedDragReleasesLastPostedPosition(t *testing.T) {
	c, b := testComputer()
	drags := 0
	b.postHook = func(e input) error {
		if e.kind == "drag" {
			drags++
			if drags == 2 {
				return errors.New("event creation failed")
			}
		}
		return nil
	}
	_, err := c.Run(
		context.Background(),
		Request{Action: "drag", Window: "w1", X: 10, Y: 10, ToX: 100, ToY: 100},
	)
	if err == nil {
		t.Fatal("native event failure hidden")
	}
	last := b.events[len(b.events)-1]
	previous := b.events[len(b.events)-2]
	if last.kind != "up" || last.point != previous.point {
		t.Fatalf("release moved from posted %+v to %+v", previous, last)
	}
}

func TestComputerRequiresExplicitFocusForEachReference(t *testing.T) {
	_, b := testComputer()
	c := &Computer{native: b, refs: map[string]Window{"fresh": b.ws[0]}}
	request := Request{Action: "press", Window: "fresh", Key: "Tab"}
	if _, err := c.Run(context.Background(), request); err == nil {
		t.Fatal("input accepted without explicit focus")
	}
	if len(b.events) > 0 {
		t.Fatal("posted without focus authorization")
	}
	if _, err := c.Run(
		context.Background(),
		Request{Action: "focus", Window: "fresh"},
	); err != nil {
		t.Fatal(err)
	}
	if _, err := c.Run(context.Background(), request); err != nil {
		t.Fatal(err)
	}
	if _, err := c.Run(context.Background(), Request{Action: "windows"}); err != nil {
		t.Fatal(err)
	}
	for ref := range c.refs {
		request.Window = ref
		break
	}
	if _, err := c.Run(context.Background(), request); err == nil {
		t.Fatal("fresh list retained focus authorization")
	}
}

func TestComputerPointerReceiverAndSystemCursor(t *testing.T) {
	for _, mode := range []string{"cursor", "clickthrough"} {
		t.Run(mode, func(t *testing.T) {
			c, b := testComputer()
			if mode == "cursor" {
				cursor := b.ws[0]
				cursor.ID = 4
				cursor.Layer = 2147483630
				cursor.Cursor = true
				b.ws = append([]Window{cursor}, b.ws...)
			} else {
				b.receiverErr = errors.New("accessibility hit belongs to another window")
			}
			_, err := c.Run(
				context.Background(),
				Request{Action: "click", Window: "w1", X: 10, Y: 10},
			)
			if mode == "cursor" && err != nil {
				t.Fatal(err)
			}
			if mode == "clickthrough" && (err == nil || len(b.events) != 0) {
				t.Fatalf("unverified receiver accepted: %v %+v", err, b.events)
			}
		})
	}
}
