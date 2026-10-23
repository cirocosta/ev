package computer

import (
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"slices"
	"strings"
	"unicode/utf8"
)

// Request is the bounded native action surface. Pointer coordinates are local
// points, including the titlebar; bounds uses global screen points.
type Request struct {
	Action    string  `json:"action"`
	Window    string  `json:"window,omitempty"`
	X         float64 `json:"x,omitempty"`
	Y         float64 `json:"y,omitempty"`
	ToX       float64 `json:"to_x,omitempty"`
	ToY       float64 `json:"to_y,omitempty"`
	Button    string  `json:"button,omitempty"`
	Count     int     `json:"count,omitempty"`
	Direction string  `json:"direction,omitempty"`
	Amount    int     `json:"amount,omitempty"`
	Key       string  `json:"key,omitempty"`
	Text      string  `json:"text,omitempty"`
	ScreenX   float64 `json:"screen_x,omitempty"`
	ScreenY   float64 `json:"screen_y,omitempty"`
	Width     float64 `json:"width,omitempty"`
	Height    float64 `json:"height,omitempty"`
}

type actionFields struct{ optional, required string }

var actionTable = map[string]actionFields{
	"diagnostics": {}, "windows": {},
	"screenshot": {required: "window"}, "focus": {required: "window"},
	"move":   {required: "window x y"},
	"click":  {optional: "button count", required: "window x y"},
	"drag":   {required: "window x y to_x to_y"},
	"scroll": {optional: "amount", required: "window x y direction"},
	"press":  {required: "window key"},
	"type":   {required: "window text"},
	"bounds": {required: "window screen_x screen_y width height"},
}

// Parse rejects irrelevant, missing, null and out-of-range fields before effects
// are approved or any OS APIs are called.
func Parse(data json.RawMessage) (Request, error) {
	var r Request
	if len(data) > 16<<10 {
		return r, errors.New("computer arguments exceed 16 KiB; send less text")
	}
	if err := json.Unmarshal(data, &r); err != nil {
		return r, fmt.Errorf("invalid computer arguments: %w", err)
	}
	a, ok := actionTable[r.Action]
	if !ok {
		return r, errors.New("unknown computer action; start with diagnostics or windows")
	}
	var fields map[string]json.RawMessage
	if err := json.Unmarshal(data, &fields); err != nil {
		return r, err
	}
	if err := checkFields(fields, a); err != nil {
		return r, err
	}
	if err := r.checkExplicitDefaults(fields); err != nil {
		return r, err
	}
	return r, r.validate()
}

func (r Request) checkExplicitDefaults(fields map[string]json.RawMessage) error {
	for key, value := range map[string]int{"count": r.Count, "amount": r.Amount} {
		if _, present := fields[key]; present && value == 0 {
			return fmt.Errorf("%s must be positive when supplied; omit it for the default", key)
		}
	}
	return nil
}

func checkFields(fields map[string]json.RawMessage, a actionFields) error {
	allowed := strings.Fields("action " + a.optional + " " + a.required)
	for key, value := range fields {
		if !slices.Contains(allowed, key) || string(value) == "null" {
			return fmt.Errorf(
				"computer action does not accept %s or null values; omit irrelevant fields",
				key,
			)
		}
	}
	for _, key := range strings.Fields(a.required) {
		if _, ok := fields[key]; !ok {
			return fmt.Errorf("computer action requires %s", key)
		}
	}
	return nil
}

func (r Request) validate() error {
	if _, ok := actionTable[r.Action]; !ok {
		return errors.New("unknown computer action")
	}
	if r.Action != "diagnostics" && r.Action != "windows" &&
		(r.Window == "" || len(r.Window) > 128) {
		return errors.New("window must be a reference from computer windows")
	}
	if err := r.checkNumbers(); err != nil {
		return err
	}
	return r.checkAction()
}

func (r Request) checkClick() error {
	if r.Button != "" && r.Button != "left" && r.Button != "right" {
		return errors.New("button must be left or right")
	}
	if r.Count < 0 || r.Count > 2 {
		return errors.New("count must be 1 or 2, or omitted for 1")
	}
	return nil
}

func (r Request) checkAction() error {
	switch r.Action {
	case "click":
		return r.checkClick()
	case "scroll":
		if !slices.Contains([]string{"up", "down", "left", "right"}, r.Direction) || r.Amount < 0 ||
			r.Amount > 2000 {
			return errors.New(
				"scroll needs direction up/down/left/right and amount 1..2000 (default 600)",
			)
		}
	case "press":
		_, err := keyInputs(r.Key)
		return err
	case "type":
		if r.Text == "" || len(r.Text) > 4096 || !utf8.ValidString(r.Text) ||
			strings.ContainsRune(r.Text, 0) {
			return errors.New(
				"type needs 1..4096 bytes of UTF-8 text without NUL; it does not use the clipboard",
			)
		}
	}
	return nil
}

func (r Request) checkNumbers() error {
	for _, v := range []float64{r.X, r.Y, r.ToX, r.ToY, r.ScreenX, r.ScreenY, r.Width, r.Height} {
		if math.IsNaN(v) || math.IsInf(v, 0) || math.Abs(v) > 100000 {
			return errors.New("coordinates must be finite screen points between -100000 and 100000")
		}
	}
	if r.X < 0 || r.Y < 0 || r.ToX < 0 || r.ToY < 0 {
		return errors.New("pointer coordinates must be nonnegative window-local points")
	}
	if r.Action == "bounds" &&
		(r.Width < 100 || r.Width > 8192 || r.Height < 100 || r.Height > 8192) {
		return errors.New("window width and height must be 100..8192 points")
	}
	return nil
}

// Effect identifies the action and opaque target, never the typed text or key.
func (r Request) Effect() string {
	if r.Action == "diagnostics" || r.Action == "windows" || r.Action == "screenshot" {
		return ""
	}
	return "computer " + r.Action + " window " + r.Window + " (shared desktop; input is not sandboxed)"
}
