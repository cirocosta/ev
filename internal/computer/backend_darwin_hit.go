//go:build darwin

package computer

import (
	"context"
	"fmt"
)

// receiver is a best-effort accessibility hit test, not delivery isolation.
// another window can move over the point after this check.
func (n *nativeBackend) receiver(ctx context.Context, w Window, p Point) error {
	hit, err := n.pointerElement(ctx, p)
	if err != nil {
		return err
	}
	defer n.a.CFRelease(hit)
	if err := n.receiverWindow(ctx, hit, w); err != nil {
		return err
	}
	// reject ambiguous matching windows and sheets using the same public AX scan
	// as focus verification; AX does not expose a public CG window identifier.
	app, win, err := n.target(ctx, w)
	if err != nil {
		return err
	}
	defer n.a.CFRelease(app)
	defer n.a.CFRelease(win)
	return ctx.Err()
}

func (n *nativeBackend) pointerElement(ctx context.Context, p Point) (uintptr, error) {
	if err := ctx.Err(); err != nil {
		return 0, err
	}
	a := n.a
	system := a.AXUIElementCreateSystemWide()
	if system == 0 {
		return 0, fmt.Errorf("create system-wide AX element")
	}
	defer a.CFRelease(system)
	if err := ctx.Err(); err != nil {
		return 0, err
	}
	// setting a timeout on the system-wide element changes the process-wide
	// default. do not do that: this synchronous public hit-test call cannot be
	// bounded locally. cancellation is observed immediately after it returns.
	var hit uintptr
	code := a.AXUIElementCopyElementAtPosition(system, float32(p.X), float32(p.Y), &hit)
	if err := ctx.Err(); err != nil {
		if hit != 0 {
			a.CFRelease(hit)
		}
		return 0, err
	}
	if code != 0 || hit == 0 {
		if hit != 0 {
			a.CFRelease(hit)
		}
		return 0, fmt.Errorf("determine pointer receiver: AX error %d", code)
	}
	return hit, nil
}

func (a *nativeAPI) hitPID(ctx context.Context, element uintptr, pid int32) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	if err := a.short(ctx, element); err != nil {
		return err
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	var actual int32
	code := a.AXUIElementGetPid(element, &actual)
	if err := ctx.Err(); err != nil {
		return err
	}
	if code != 0 || actual != pid {
		return fmt.Errorf("pointer receiver PID does not match target: AX error %d", code)
	}
	return nil
}

func (n *nativeBackend) receiverWindow(ctx context.Context, hit uintptr, w Window) error {
	a := n.a
	if err := a.hitPID(ctx, hit, w.PID); err != nil {
		return err
	}
	role, err := a.attr(ctx, hit, "AXRole")
	if err != nil {
		return err
	}
	defer a.CFRelease(role)
	if err := ctx.Err(); err != nil {
		return err
	}
	name := a.text(role)
	if err := ctx.Err(); err != nil {
		return err
	}
	if name == "" || name == "AXSheet" {
		return fmt.Errorf("cannot determine non-sheet pointer receiver")
	}
	win := hit
	if name != "AXWindow" {
		win, err = a.attr(ctx, hit, "AXWindow")
		if err != nil {
			return err
		}
		defer a.CFRelease(win)
	}
	return a.checkReceiverWindow(ctx, win, w)
}

func (a *nativeAPI) checkReceiverWindow(ctx context.Context, win uintptr, w Window) error {
	if err := a.hitPID(ctx, win, w.PID); err != nil {
		return err
	}
	role, err := a.attr(ctx, win, "AXRole")
	if err != nil {
		return err
	}
	defer a.CFRelease(role)
	if err := ctx.Err(); err != nil {
		return err
	}
	name := a.text(role)
	if err := ctx.Err(); err != nil {
		return err
	}
	if name != "AXWindow" {
		return fmt.Errorf("pointer receiver is not a window")
	}
	matches, err := a.matches(ctx, win, w)
	if e := ctx.Err(); e != nil {
		return e
	}
	if err != nil {
		return err
	}
	if !matches {
		return fmt.Errorf("pointer receiver window does not match target")
	}
	err = a.noModal(ctx, win)
	if e := ctx.Err(); e != nil {
		return e
	}
	return err
}
