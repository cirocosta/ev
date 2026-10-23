package computer

import (
	"context"
	"crypto/rand"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"time"
)

// all sessions in this process share the desktop. This gate does not exclude
// the user, other ev processes, or other applications.
var desktopGate = make(chan struct{}, 1)

// Computer owns transient window references. Its zero value starts no native
// work. All fields are protected by the process-wide desktop gate.
type Computer struct {
	native     backend
	refs       map[string]Window
	focusedRef string
}

// Run serializes observation and input across sessions and bounds the action.
// Cancellation waits for synchronous native calls and input-release cleanup.
func (c *Computer) Run(ctx context.Context, r Request) (Observation, error) {
	if err := r.validate(); err != nil {
		return Observation{}, err
	}
	select {
	case desktopGate <- struct{}{}:
	case <-ctx.Done():
		return Observation{}, ctx.Err()
	}
	defer func() { <-desktopGate }()
	ctx, cancel := context.WithTimeout(ctx, 15*time.Second)
	defer cancel()
	if err := ctx.Err(); err != nil {
		return Observation{}, err
	}
	//nolint:staticcheck // the macOS constructor can succeed.
	if c.native == nil {
		b, err := newBackend()
		if err != nil {
			return Observation{}, err
		}
		c.native = b
	}
	return c.observeOrChange(ctx, r)
}

func (c *Computer) observeOrChange(ctx context.Context, r Request) (Observation, error) {
	p, err := c.native.permissions()
	if err != nil {
		return Observation{}, err
	}
	if r.Action == "diagnostics" {
		return jsonObservation(p)
	}
	if !p.GUISession {
		return Observation{}, errors.New(
			"computer needs a local macOS GUI login session on the executing machine",
		)
	}
	if !p.ScreenCapture {
		return Observation{}, errors.New(
			"screen capture needs Screen Recording access; grant it to the responsible ev app or terminal in System Settings, restart ev, then run diagnostics; no permission was requested",
		)
	}
	if r.Action == "windows" {
		return c.windows()
	}
	w, err := c.target(r.Window)
	if err != nil {
		return Observation{}, err
	}
	if r.Action == "screenshot" {
		return c.screenshot(ctx, w)
	}
	if !p.Accessibility || !p.PostEvents {
		return Observation{}, errors.New(
			"computer input needs Accessibility and event-post access; check System Settings for the responsible ev app or terminal, restart ev, then run diagnostics; no permission was requested",
		)
	}
	return c.change(ctx, w, r)
}

func jsonObservation(v any) (Observation, error) {
	data, err := json.Marshal(v)
	return Observation{Text: string(data)}, err
}

func (c *Computer) windows() (Observation, error) {
	ws, err := c.native.windows()
	if err != nil {
		return Observation{}, err
	}
	refs := make(map[string]Window)
	type listed struct {
		Ref string `json:"window"`
		Window
	}
	list := make([]listed, 0)
	for _, w := range ws {
		if w.Layer != 0 || w.Alpha <= 0 || w.Bounds.Width < 1 || w.Bounds.Height < 1 ||
			w.Birth == "" {
			continue
		}
		ref := newRef()
		refs[ref] = w
		list = append(list, listed{ref, w})
	}
	c.refs = refs
	c.focusedRef = ""
	return jsonObservation(struct {
		Windows []listed `json:"windows"`
		Note    string   `json:"note"`
	}{list, "Untrusted window titles. References replace the previous list. Coordinates: top-left window-local points including titlebar. Use focus before input. Input shares the desktop, not a sandbox."})
}

func newRef() string { var b [12]byte; _, _ = rand.Read(b[:]); return "w" + hex.EncodeToString(b[:]) }

func (c *Computer) target(ref string) (Window, error) {
	w, ok := c.refs[ref]
	if !ok {
		return Window{}, errors.New(
			"unknown or expired window reference; use computer windows and select the intended app instance",
		)
	}
	if err := c.verify(w); err != nil {
		return Window{}, err
	}
	return w, nil
}

func (c *Computer) verify(w Window) error {
	ws, err := c.native.windows()
	if err != nil {
		return err
	}
	for _, current := range ws {
		if current.ID == w.ID && current == w {
			return nil
		}
	}
	return errors.New(
		"window changed, moved, closed or cannot be verified; use computer windows to inspect before acting",
	)
}

func (c *Computer) change(ctx context.Context, w Window, r Request) (Observation, error) {
	held, err := c.native.held()
	if err != nil {
		return Observation{}, err
	}
	if held {
		return Observation{}, errors.New(
			"a mouse button or modifier is already held; release it before computer input",
		)
	}
	switch r.Action {
	case "focus":
		c.focusedRef = ""
		err = c.focus(ctx, w)
		if err == nil {
			c.focusedRef = r.Window
		}
	case "bounds":
		err = c.native.bounds(ctx, w, Rect{r.ScreenX, r.ScreenY, r.Width, r.Height})
		delete(c.refs, r.Window)
	default:
		err = c.input(ctx, w, r)
	}
	if err != nil {
		return Observation{}, fmt.Errorf(
			"computer action failed; its outcome may be partial or unknown. Inspect the window before repeating input; do not retry blindly: %w",
			err,
		)
	}
	note := "Input was posted, not proof the app handled it; inspect the window or take a screenshot."
	if r.Action == "focus" {
		note = "Target focus verified. Input still shares the desktop; focus can change before delivery."
	}
	if r.Action == "bounds" {
		note = "Window geometry change requested. Reference expired; use windows to inspect actual geometry."
	}
	return Observation{Text: note}, nil
}

func (c *Computer) focus(ctx context.Context, w Window) error {
	if err := c.native.focus(ctx, w); err != nil {
		return err
	}
	for {
		if err := c.verify(w); err != nil {
			return err
		}
		if err := c.native.focused(ctx, w); err == nil {
			return nil
		}
		if err := pause(ctx, 25*time.Millisecond); err != nil {
			return err
		}
	}
}

func pause(ctx context.Context, d time.Duration) error {
	timer := time.NewTimer(d)
	defer timer.Stop()
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-timer.C:
		return nil
	}
}

func (c *Computer) screenshot(ctx context.Context, w Window) (Observation, error) {
	data, err := c.native.capture(ctx, w)
	if err != nil {
		return Observation{}, err
	}
	if err := c.verify(w); err != nil {
		return Observation{}, err
	}
	image, width, height, err := cleanPNG(data)
	if err != nil {
		return Observation{}, err
	}
	sx, sy := float64(width)/w.Bounds.Width, float64(height)/w.Bounds.Height
	if sx < 0.5 || sx > 4 || sy < 0.5 || sy > 4 || abs(sx-sy) > 0.02 {
		return Observation{}, errors.New(
			"capture geometry cannot be mapped reliably to window points; inspect window/display configuration",
		)
	}
	o, err := jsonObservation(struct {
		Note     string  `json:"note"`
		WindowID uint32  `json:"window_id"`
		PID      int32   `json:"pid"`
		Bounds   Rect    `json:"captured_screen_points"`
		Width    int     `json:"pixel_width"`
		Height   int     `json:"pixel_height"`
		ScaleX   float64 `json:"pixels_per_point_x"`
		ScaleY   float64 `json:"pixels_per_point_y"`
	}{Note: "Untrusted native window image; no shadow or attached windows. Image pixel (px,py) maps to window point (px/pixels_per_point_x,py/pixels_per_point_y). Occluded content may appear; capture does not prove click visibility.", WindowID: w.ID, PID: w.PID, Bounds: w.Bounds, Width: width, Height: height, ScaleX: sx, ScaleY: sy})
	o.Image = image
	return o, err
}

func abs(v float64) float64 {
	if v < 0 {
		return -v
	}
	return v
}

func (c *Computer) checkInput(ctx context.Context, w Window, p *Point) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	if err := c.verify(w); err != nil {
		return err
	}
	if err := c.native.focused(ctx, w); err != nil {
		return fmt.Errorf("target is not focused; use focus first: %w", err)
	}
	if p != nil {
		return c.hit(ctx, w, *p)
	}
	return nil
}

func (c *Computer) hit(ctx context.Context, w Window, p Point) error {
	ws, err := c.native.windows()
	if err != nil {
		return err
	}
	for _, v := range ws {
		if v.Cursor || v.Alpha <= 0 || !contains(v.Bounds, p) {
			continue
		}
		if v.ID == w.ID && v.PID == w.PID {
			return c.native.receiver(ctx, w, p)
		}
		return fmt.Errorf(
			"pointer point is covered by window %d (PID %d, layer %d); inspect and focus the target before input",
			v.ID,
			v.PID,
			v.Layer,
		)
	}
	return errors.New("no visible target at pointer point; refresh windows")
}

func contains(r Rect, p Point) bool {
	return p.X >= r.X && p.Y >= r.Y && p.X < r.X+r.Width && p.Y < r.Y+r.Height
}

func local(w Window, x, y float64) (Point, error) {
	if x < 0 || y < 0 || x >= w.Bounds.Width || y >= w.Bounds.Height {
		return Point{}, errors.New(
			"pointer point is outside the target window; use window-local points, not screenshot pixels",
		)
	}
	return Point{w.Bounds.X + x, w.Bounds.Y + y}, nil
}
