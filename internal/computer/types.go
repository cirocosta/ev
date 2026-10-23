// Package computer observes macOS windows and sends best-effort verified OS input.
// It is not a desktop sandbox: focus can change between verification and delivery.
package computer

import "context"

// Rect uses global screen points, with the main display's top-left as origin.
type Rect struct {
	X      float64 `json:"x"`
	Y      float64 `json:"y"`
	Width  float64 `json:"width"`
	Height float64 `json:"height"`
}

// Point is a position in screen points.
type Point struct{ X, Y float64 }

// Window is a native discovery record, not durable session state.
type Window struct {
	ID     uint32  `json:"id"`
	PID    int32   `json:"pid"`
	Birth  string  `json:"-"`
	App    string  `json:"app"`
	Title  string  `json:"title"`
	Bounds Rect    `json:"bounds"`
	Layer  int     `json:"-"`
	Alpha  float64 `json:"-"`
	Cursor bool    `json:"-"`
}

// Permissions reports preflight checks without requesting system permissions.
type Permissions struct {
	Supported     bool `json:"supported"`
	Accessibility bool `json:"accessibility"`
	ScreenCapture bool `json:"screen_capture"`
	PostEvents    bool `json:"post_events"`
	GUISession    bool `json:"gui_session"`
}

// Observation is text plus an image only for an explicit screenshot.
type Observation struct {
	Text  string
	Image []byte
}

// input describes one native event. key values are macOS virtual key codes;
// flags use CGEventFlags. text uses Unicode injection, never the clipboard.
type input struct {
	kind   string
	point  Point
	button int
	count  int
	key    uint16
	flags  uint64
	text   string
	dx, dy int32
}

type backend interface {
	permissions() (Permissions, error)
	windows() ([]Window, error)
	focus(context.Context, Window) error
	focused(context.Context, Window) error
	receiver(context.Context, Window, Point) error
	bounds(context.Context, Window, Rect) error
	held() (bool, error)
	post(input) error
	capture(context.Context, Window) ([]byte, error)
}
