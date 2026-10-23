//go:build darwin

package computer

import (
	"bytes"
	"context"
	"encoding/json"
	"image/png"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

type liveFixtureState struct {
	PassThroughReady   bool           `json:"pass_through_ready"`
	IgnoresMouseEvents bool           `json:"ignores_mouse_events"`
	UnderlyingClick    int            `json:"underlying_click"`
	Ready              bool           `json:"ready"`
	PID                int            `json:"pid"`
	Text               string         `json:"text"`
	Focused            bool           `json:"focused"`
	EditorY            float64        `json:"editor_y"`
	Events             map[string]int `json:"events"`
}

type liveFixtureWindow struct {
	Ref string `json:"window"`
	Window
}

func TestComputerLiveFixture(t *testing.T) {
	if os.Getenv("EV_COMPUTER_TEST_LIVE") != "1" {
		t.Skip("set EV_COMPUTER_TEST_LIVE=1 to drive only a disposable native fixture")
	}
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Minute)
	defer cancel()
	dir := t.TempDir()
	binary := filepath.Join(dir, "computer-fixture")
	compile := exec.CommandContext(ctx, "/usr/bin/swiftc", "testdata/fixture.swift", "-o", binary)
	compile.Env = append(
		os.Environ(),
		"HOME="+dir,
		"CLANG_MODULE_CACHE_PATH="+filepath.Join(dir, "modules"),
	)
	if output, err := compile.CombinedOutput(); err != nil {
		t.Fatalf("live fixture needs /usr/bin/swiftc and the macOS SDK: %v\n%s", err, output)
	}
	title := "ev-computer-fixture-" + filepath.Base(dir)
	statePath := filepath.Join(dir, "state.json")
	child := exec.CommandContext(ctx, binary, statePath, title)
	child.Env = append(os.Environ(), "HOME="+dir, "CFFIXED_USER_HOME="+dir)
	var logs bytes.Buffer
	child.Stdout, child.Stderr = &logs, &logs
	if err := child.Start(); err != nil {
		t.Fatal(err)
	}
	// kill only the process we started, and reap it before TempDir cleanup.
	t.Cleanup(
		func() { _ = child.Process.Kill(); _ = child.Wait(); t.Logf("fixture output: %s", logs.String()) },
	)
	pid := child.Process.Pid
	state := liveWaitState(
		ctx,
		t,
		statePath,
		func(s liveFixtureState) bool { return s.Ready && s.PID == pid },
	)
	var computer Computer
	window := liveFindWindow(ctx, t, &computer, pid, title)
	liveRun(ctx, t, &computer, map[string]any{"action": "focus", "window": window.Ref})
	liveWaitState(ctx, t, statePath, func(s liveFixtureState) bool { return s.Focused })
	liveRun(
		ctx,
		t,
		&computer,
		map[string]any{"action": "click", "window": window.Ref, "x": 60, "y": state.EditorY},
	)
	original := "Hello, café 日本語 🧪"
	liveRun(
		ctx,
		t,
		&computer,
		map[string]any{"action": "type", "window": window.Ref, "text": original},
	)
	liveWaitState(ctx, t, statePath, func(s liveFixtureState) bool { return s.Text == original })
	liveRun(
		ctx,
		t,
		&computer,
		map[string]any{"action": "press", "window": window.Ref, "key": "cmd+a"},
	)
	replacement := "Replaced: naïve 世界 🚀"
	liveRun(
		ctx,
		t,
		&computer,
		map[string]any{"action": "type", "window": window.Ref, "text": replacement},
	)
	liveWaitState(ctx, t, statePath, func(s liveFixtureState) bool { return s.Text == replacement })
	liveCapture(ctx, t, &computer, window)
	livePointerEvents(ctx, t, &computer, window, statePath)
	old := window.Ref
	target := window.Bounds
	target.Width += 40
	target.Height += 30
	liveRun(
		ctx,
		t,
		&computer,
		map[string]any{
			"action":   "bounds",
			"window":   old,
			"screen_x": target.X,
			"screen_y": target.Y,
			"width":    target.Width,
			"height":   target.Height,
		},
	)
	request := liveParse(t, map[string]any{"action": "screenshot", "window": old})
	if _, err := computer.Run(ctx, request); err == nil {
		t.Fatal("bounds did not expire the old reference")
	}
	window = liveFindWindow(ctx, t, &computer, pid, title)
	if window.Bounds != target {
		t.Fatalf("bounds = %+v, want %+v", window.Bounds, target)
	}
	liveCapture(ctx, t, &computer, window)
	livePassThrough(ctx, t, &computer, pid, title, statePath)
}

func livePassThrough(ctx context.Context, t *testing.T, c *Computer, pid int, title, path string) {
	t.Helper()
	if err := os.WriteFile(path+".control", []byte("pass_through"), 0o600); err != nil {
		t.Fatal(err)
	}
	liveWaitState(ctx, t, path, func(s liveFixtureState) bool {
		return s.PassThroughReady && s.IgnoresMouseEvents && s.PID == pid
	})
	underlying := liveFindWindow(ctx, t, c, pid, title+"-underlying")
	// listing refreshes references; resolve the main window last.
	main := liveFindWindow(ctx, t, c, pid, title)
	liveRun(ctx, t, c, map[string]any{"action": "focus", "window": main.Ref})
	before := liveWaitState(ctx, t, path, func(s liveFixtureState) bool { return s.Focused })
	// both possible receivers belong to the child, even if the guard fails.
	x, y := 500.0, main.Bounds.Height-60
	screenX, screenY := main.Bounds.X+x, main.Bounds.Y+y
	if screenX <= underlying.Bounds.X || screenX >= underlying.Bounds.X+underlying.Bounds.Width ||
		screenY <= underlying.Bounds.Y || screenY >= underlying.Bounds.Y+underlying.Bounds.Height {
		t.Fatal("click-through test point is not inside both fixture windows")
	}
	_, err := c.Run(ctx, liveParse(t, map[string]any{
		"action": "click", "window": main.Ref, "x": x, "y": y,
	}))
	if err == nil {
		t.Error(
			"click-through target was accepted; pointer guard must reject a different receiving window before posting",
		)
	} else if !strings.Contains(err.Error(), "pointer receiver window does not match target") {
		t.Errorf("click-through target rejected for an unrelated reason: %v", err)
	} else {
		t.Logf("click-through target rejected: %v", err)
	}
	// allow the child's event loop to report any wrongly posted event.
	if err := pause(ctx, 500*time.Millisecond); err != nil {
		t.Fatal(err)
	}
	after := liveWaitState(
		ctx,
		t,
		path,
		func(s liveFixtureState) bool { return s.PassThroughReady },
	)
	t.Logf("click-through receiver evidence: before=%+v after=%+v", before, after)
	if after.UnderlyingClick != before.UnderlyingClick {
		t.Errorf(
			"underlying fixture received a click: before=%d after=%d",
			before.UnderlyingClick,
			after.UnderlyingClick,
		)
	}
	if after.Events["click"] != before.Events["click"] {
		t.Error("main fixture received a click despite expected rejection before posting")
	}
}

func liveParse(t *testing.T, fields map[string]any) Request {
	t.Helper()
	data, err := json.Marshal(fields)
	if err != nil {
		t.Fatal(err)
	}
	request, err := Parse(data)
	if err != nil {
		t.Fatal(err)
	}
	return request
}

func liveRun(ctx context.Context, t *testing.T, c *Computer, fields map[string]any) Observation {
	t.Helper()
	observation, err := c.Run(ctx, liveParse(t, fields))
	if err != nil {
		if ref, ok := fields["window"].(string); ok {
			if old, exists := c.refs[ref]; exists {
				ws, _ := c.native.windows()
				for _, current := range ws {
					if current.ID == old.ID {
						t.Logf("fixture target before=%+v after=%+v", old, current)
					}
				}
			}
		}
		t.Fatalf("%s: %v", fields["action"], err)
	}
	return observation
}

func liveFindWindow(
	ctx context.Context,
	t *testing.T,
	c *Computer,
	pid int,
	title string,
) liveFixtureWindow {
	t.Helper()
	for ctx.Err() == nil {
		observation := liveRun(ctx, t, c, map[string]any{"action": "windows"})
		var result struct {
			Windows []liveFixtureWindow `json:"windows"`
		}
		if err := json.Unmarshal([]byte(observation.Text), &result); err != nil {
			t.Fatal(err)
		}
		for _, window := range result.Windows {
			if int(window.PID) == pid && window.Title == title {
				return window
			}
		}
		if err := pause(ctx, 50*time.Millisecond); err != nil {
			break
		}
	}
	t.Fatal("child PID and unique title not found before timeout")
	return liveFixtureWindow{}
}

func liveWaitState(
	ctx context.Context,
	t *testing.T,
	path string,
	ready func(liveFixtureState) bool,
) liveFixtureState {
	t.Helper()
	var state liveFixtureState
	for ctx.Err() == nil {
		data, err := os.ReadFile(path)
		if err == nil && json.Unmarshal(data, &state) == nil && ready(state) {
			return state
		}
		if err := pause(ctx, 25*time.Millisecond); err != nil {
			break
		}
	}
	t.Fatalf("fixture did not report expected state: %+v (%v)", state, ctx.Err())
	return state
}

func liveCapture(ctx context.Context, t *testing.T, c *Computer, w liveFixtureWindow) {
	t.Helper()
	observation := liveRun(ctx, t, c, map[string]any{"action": "screenshot", "window": w.Ref})
	img, err := png.Decode(bytes.NewReader(observation.Image))
	if err != nil {
		t.Fatal(err)
	}
	var metadata struct {
		Width  int     `json:"pixel_width"`
		Height int     `json:"pixel_height"`
		ScaleX float64 `json:"pixels_per_point_x"`
		ScaleY float64 `json:"pixels_per_point_y"`
	}
	if err := json.Unmarshal([]byte(observation.Text), &metadata); err != nil {
		t.Fatal(err)
	}
	if img.Bounds().Dx() != metadata.Width || img.Bounds().Dy() != metadata.Height {
		t.Fatal("PNG dimensions differ from metadata")
	}
	if abs(float64(metadata.Width)/metadata.ScaleX-w.Bounds.Width) > 1 ||
		abs(float64(metadata.Height)/metadata.ScaleY-w.Bounds.Height) > 1 {
		t.Fatal("PNG size does not map to window bounds")
	}
	// sample the fixture's green background, away from editor and button.
	x, y := int(550*metadata.ScaleX), int((w.Bounds.Height-60)*metadata.ScaleY)
	r, g, b, _ := img.At(x, y).RGBA()
	// display color conversion can change channel ratios; require green to
	// dominate rather than asserting the fixture's source color verbatim.
	if g < r*3/2 || g < b*3/2 || g < 30000 {
		t.Fatalf("fixture background pixel is not green: %d %d %d", r, g, b)
	}
}

func livePointerEvents(
	ctx context.Context,
	t *testing.T,
	c *Computer,
	w liveFixtureWindow,
	path string,
) {
	t.Helper()
	// lower content avoids text selection, titlebar controls, and button tracking.
	y := w.Bounds.Height - 60
	actions := []struct {
		name   string
		fields map[string]any
	}{
		{"doubleclick", map[string]any{"action": "click", "count": 2}},
		{"rightclick", map[string]any{"action": "click", "button": "right"}},
		{"hover", map[string]any{"action": "move"}},
		{"scroll", map[string]any{"action": "scroll", "direction": "down", "amount": 80}},
		{"drag", map[string]any{"action": "drag", "to_x": 480, "to_y": y}},
	}
	for _, action := range actions {
		before := liveWaitState(ctx, t, path, func(s liveFixtureState) bool { return s.Ready }).Events[action.name]
		action.fields["window"], action.fields["x"], action.fields["y"] = w.Ref, 500, y
		liveRun(ctx, t, c, action.fields)
		liveWaitState(
			ctx,
			t,
			path,
			func(s liveFixtureState) bool { return s.Events[action.name] > before },
		)
	}
	// button placement uses bottom-origin content coordinates in the fixture.
	liveRun(
		ctx,
		t,
		c,
		map[string]any{"action": "click", "window": w.Ref, "x": 80, "y": w.Bounds.Height - 118},
	)
	liveWaitState(ctx, t, path, func(s liveFixtureState) bool { return s.Events["button"] > 0 })
	t.Logf("fixture PID %d handled pointer events", w.PID)
}
