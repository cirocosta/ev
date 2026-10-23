package computer

import (
	"context"
	"errors"
	"fmt"
	"time"
)

func (c *Computer) input(ctx context.Context, w Window, r Request) error {
	if c.focusedRef != r.Window {
		return errors.New("call computer focus with this window reference before input")
	}
	events, err := r.inputs(w)
	if err != nil {
		return err
	}
	err = c.send(ctx, w, events)
	if err != nil {
		c.focusedRef = ""
	}
	return err
}

func (r Request) inputs(w Window) ([]input, error) {
	switch r.Action {
	case "press":
		return keyInputs(r.Key)
	case "type":
		return textInputs(r.Text), nil
	}
	p, err := local(w, r.X, r.Y)
	if err != nil {
		return nil, err
	}
	switch r.Action {
	case "move":
		return []input{{kind: "move", point: p}}, nil
	case "click":
		return r.clickInputs(p), nil
	case "scroll":
		return r.scrollInputs(p), nil
	case "drag":
		return r.dragInputs(w, p)
	}
	return nil, errors.New("unsupported input action")
}

func (r Request) clickInputs(p Point) []input {
	button := 0
	if r.Button == "right" {
		button = 1
	}
	count := r.Count
	if count == 0 {
		count = 1
	}
	out := []input{{kind: "move", point: p}}
	for i := 1; i <= count; i++ {
		out = append(
			out,
			input{kind: "down", point: p, button: button, count: i},
			input{kind: "up", point: p, button: button, count: i},
		)
	}
	return out
}

func (r Request) scrollInputs(p Point) []input {
	amount := int32(r.Amount)
	if amount == 0 {
		amount = 600
	}
	e := input{kind: "scroll", point: p}
	switch r.Direction {
	case "up":
		e.dy = amount
	case "down":
		e.dy = -amount
	case "left":
		e.dx = amount
	case "right":
		e.dx = -amount
	}
	return []input{{kind: "move", point: p}, e}
}

func (r Request) dragInputs(w Window, p Point) ([]input, error) {
	to, err := local(w, r.ToX, r.ToY)
	if err != nil {
		return nil, err
	}
	out := []input{{kind: "move", point: p}, {kind: "down", point: p, count: 1}}
	for i := 1; i <= 12; i++ {
		fraction := float64(i) / 12
		out = append(
			out,
			input{
				kind:  "drag",
				point: Point{p.X + (to.X-p.X)*fraction, p.Y + (to.Y-p.Y)*fraction},
				count: 1,
			},
		)
	}
	return append(out, input{kind: "up", point: to, count: 1}), nil
}

func textInputs(text string) []input {
	var out []input
	chunk := ""
	units := 0
	flush := func() {
		if chunk != "" {
			out = append(
				out,
				input{kind: "text_down", text: chunk},
				input{kind: "text_up", text: chunk},
			)
			chunk = ""
			units = 0
		}
	}
	for _, r := range text {
		size := 1
		if r > 0xffff {
			size = 2
		}
		if units+size > 20 {
			flush()
		}
		chunk += string(r)
		units += size
	}
	flush()
	return out
}

// send retains the desktop gate through synchronous calls and cleanup. Only
// state injected by this operation is released; cancellation cannot skip it.
func (c *Computer) send(ctx context.Context, w Window, events []input) (err error) {
	var held []input
	defer func() { err = errors.Join(err, c.release(held)) }()
	for _, e := range events {
		if err = c.checkInput(ctx, w, eventPoint(e)); err != nil {
			return err
		}
		if err = ctx.Err(); err != nil {
			return err
		}
		// native post errors occur before delivery; record only posted state.
		if err = c.native.post(e); err != nil {
			return err
		}
		held = rememberDown(held, e)
		held = forgetUp(held, e)
		if err = pause(ctx, 8*time.Millisecond); err != nil {
			return err
		}
	}
	return nil
}

func eventPoint(e input) *Point {
	switch e.kind {
	case "move", "down", "up", "drag", "scroll":
		return &e.point
	}
	return nil
}

func rememberDown(held []input, e input) []input {
	switch e.kind {
	case "down", "key_down", "text_down":
		return append(held, e)
	case "drag":
		if len(held) > 0 {
			held[len(held)-1].point = e.point
		}
	}
	return held
}

func forgetUp(held []input, e input) []input {
	if len(held) == 0 {
		return held
	}
	last := held[len(held)-1]
	if releaseKind(last.kind) == e.kind {
		return held[:len(held)-1]
	}
	return held
}

func releaseKind(kind string) string {
	switch kind {
	case "down":
		return "up"
	case "key_down":
		return "key_up"
	case "text_down":
		return "text_up"
	}
	return ""
}

func (c *Computer) release(held []input) error {
	var err error
	for i := len(held) - 1; i >= 0; i-- {
		e := held[i]
		e.kind = releaseKind(e.kind)
		e.flags = 0
		if i > 0 {
			e.flags = held[i-1].flags
		}
		if postErr := c.native.post(e); postErr != nil {
			err = errors.Join(
				err,
				fmt.Errorf(
					"input release failed; a key or mouse button may remain held: %w",
					postErr,
				),
			)
		}
	}
	return err
}
