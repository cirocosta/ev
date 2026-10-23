//go:build darwin

package computer

import (
	"context"
	"errors"
	"fmt"
	"unsafe"
)

type axReadError struct {
	name string
	code int32
}

func (e axReadError) Error() string { return fmt.Sprintf("read %s: AX error %d", e.name, e.code) }
func absentAX(err error) bool {
	var e axReadError
	return errors.As(err, &e) && (e.code == -25205 || e.code == -25212)
}

func (a *nativeAPI) attr(ctx context.Context, o uintptr, name string) (uintptr, error) {
	if e := ctx.Err(); e != nil {
		return 0, e
	}
	k := a.str(name)
	if k == 0 {
		return 0, fmt.Errorf("create AX attribute")
	}
	defer a.CFRelease(k)
	var v uintptr
	if e := ctx.Err(); e != nil {
		return 0, e
	}
	if code := a.AXUIElementCopyAttributeValue(o, k, &v); code != 0 {
		return 0, axReadError{name, code}
	}
	if v == 0 {
		return 0, fmt.Errorf("read %s: empty AX value", name)
	}
	return v, nil
}

func (a *nativeAPI) set(ctx context.Context, o uintptr, name string, v uintptr) error {
	if e := ctx.Err(); e != nil {
		return e
	}
	k := a.str(name)
	if k == 0 {
		return fmt.Errorf("create AX attribute")
	}
	defer a.CFRelease(k)
	if e := ctx.Err(); e != nil {
		return e
	}
	if code := a.AXUIElementSetAttributeValue(o, k, v); code != 0 {
		return fmt.Errorf("set %s: AX error %d", name, code)
	}
	return nil
}

func (a *nativeAPI) short(ctx context.Context, o uintptr) error {
	if e := ctx.Err(); e != nil {
		return e
	}
	if !a.typed(o, a.AXUIElementGetTypeID()) {
		return fmt.Errorf("invalid AX element")
	}
	if c := a.AXUIElementSetMessagingTimeout(o, 0.3); c != 0 {
		return fmt.Errorf("set AX timeout: %d", c)
	}
	return nil
}

func (a *nativeAPI) axPair(
	ctx context.Context,
	o uintptr,
	name string,
	kind int32,
) (nativePoint, error) {
	if e := ctx.Err(); e != nil {
		return nativePoint{}, e
	}
	var p nativePoint
	v, e := a.attr(ctx, o, name)
	if e != nil {
		return p, e
	}
	defer a.CFRelease(v)
	if !a.typed(v, a.AXValueGetTypeID()) || !a.AXValueGetValue(v, kind, unsafe.Pointer(&p)) {
		return p, fmt.Errorf("invalid AX geometry")
	}
	return p, nil
}

func (a *nativeAPI) matches(ctx context.Context, o uintptr, w Window) (bool, error) {
	if e := ctx.Err(); e != nil {
		return false, e
	}
	if e := a.short(ctx, o); e != nil {
		return false, e
	}
	p, e := a.axPair(ctx, o, "AXPosition", 1)
	if e != nil {
		return false, e
	}
	s, e := a.axPair(ctx, o, "AXSize", 2)
	if e != nil {
		return false, e
	}
	if (Rect{p.X, p.Y, s.X, s.Y}) != w.Bounds {
		return false, nil
	}
	t, e := a.attr(ctx, o, "AXTitle")
	if e != nil {
		if absentAX(e) {
			return w.Title == "", nil
		}
		return false, e
	}
	defer a.CFRelease(t)
	if !a.typed(t, a.CFStringGetTypeID()) {
		return false, fmt.Errorf("invalid AX title")
	}
	return a.text(t) == w.Title, nil
}

func (a *nativeAPI) noModal(ctx context.Context, o uintptr) error {
	v, e := a.attr(ctx, o, "AXSheets")
	if e == nil {
		defer a.CFRelease(v)
		if !a.typed(v, a.CFArrayGetTypeID()) || a.CFArrayGetCount(v) != 0 {
			return fmt.Errorf("window has sheets or invalid sheet state")
		}
	} else if !absentAX(e) {
		return e
	}
	v, e = a.attr(ctx, o, "AXModal")
	if e != nil {
		if absentAX(e) {
			return nil
		}
		return e
	}
	defer a.CFRelease(v)
	if !a.typed(v, a.CFBooleanGetTypeID()) || a.CFBooleanGetValue(v) {
		return fmt.Errorf("modal window is not supported")
	}
	return nil
}

func (n *nativeBackend) target(ctx context.Context, w Window) (uintptr, uintptr, error) {
	if e := ctx.Err(); e != nil {
		return 0, 0, e
	}
	a := n.a
	app := a.AXUIElementCreateApplication(w.PID)
	if app == 0 {
		return 0, 0, fmt.Errorf("create AX application")
	}
	win, e := n.findWindow(ctx, app, w)
	if e != nil {
		a.CFRelease(app)
		return 0, 0, e
	}
	return app, win, nil
}

func (n *nativeBackend) findWindow(ctx context.Context, app uintptr, w Window) (uintptr, error) {
	if e := ctx.Err(); e != nil {
		return 0, e
	}
	a := n.a
	if e := a.short(ctx, app); e != nil {
		return 0, e
	}
	list, e := a.attr(ctx, app, "AXWindows")
	if e != nil {
		return 0, e
	}
	defer a.CFRelease(list)
	if !a.typed(list, a.CFArrayGetTypeID()) {
		return 0, fmt.Errorf("invalid AX windows")
	}
	count := a.CFArrayGetCount(list)
	if count < 0 || count > 2048 {
		return 0, fmt.Errorf("AX window count exceeds limit")
	}
	found, e := a.uniqueWindow(ctx, list, count, w)
	if e != nil {
		return 0, e
	}
	if e := a.noModal(ctx, found); e != nil {
		return 0, e
	}
	// retain the match independently of the AXWindows array.
	return a.CFRetain(found), nil
}

func (a *nativeAPI) uniqueWindow(
	ctx context.Context,
	list uintptr,
	count int64,
	w Window,
) (uintptr, error) {
	if e := ctx.Err(); e != nil {
		return 0, e
	}
	var found uintptr
	for i := int64(0); i < count; i++ {
		o := a.CFArrayGetValueAtIndex(list, i)
		ok, e := a.matches(ctx, o, w)
		if e != nil {
			return 0, e
		}
		if !ok {
			continue
		}
		if found != 0 {
			return 0, fmt.Errorf("ambiguous AX window match")
		}
		found = o
	}
	if found == 0 {
		return 0, fmt.Errorf("no exact AX geometry and title match")
	}
	return found, nil
}

func (n *nativeBackend) focus(ctx context.Context, w Window) error {
	if e := ctx.Err(); e != nil {
		return e
	}
	app, win, e := n.target(ctx, w)
	if e != nil {
		return e
	}
	defer n.a.CFRelease(app)
	defer n.a.CFRelease(win)
	if e = n.a.set(ctx, app, "AXFrontmost", nativeTrue); e != nil {
		return e
	}
	k := n.a.str("AXRaise")
	if k == 0 {
		return fmt.Errorf("create AX raise action")
	}
	defer n.a.CFRelease(k)
	if e := ctx.Err(); e != nil {
		return e
	}
	if c := n.a.AXUIElementPerformAction(win, k); c != 0 {
		return fmt.Errorf("raise window: AX error %d", c)
	}
	// focused verifies the result; window focus attributes need not be writable.
	return ctx.Err()
}

func (n *nativeBackend) focused(ctx context.Context, w Window) error {
	if e := ctx.Err(); e != nil {
		return e
	}
	app, win, e := n.target(ctx, w)
	if e != nil {
		return e
	}
	defer n.a.CFRelease(app)
	defer n.a.CFRelease(win)
	v, e := n.a.attr(ctx, app, "AXFrontmost")
	if e != nil {
		return e
	}
	defer n.a.CFRelease(v)
	if !n.a.typed(v, n.a.CFBooleanGetTypeID()) || !n.a.CFBooleanGetValue(v) {
		return fmt.Errorf("target application is not frontmost")
	}
	f, e := n.a.attr(ctx, app, "AXFocusedWindow")
	if e != nil {
		return e
	}
	defer n.a.CFRelease(f)
	ok, e := n.a.matches(ctx, f, w)
	if e != nil {
		return e
	}
	if !ok {
		return fmt.Errorf("target window is not focused")
	}
	return n.a.noModal(ctx, f)
}

func (n *nativeBackend) bounds(ctx context.Context, w Window, r Rect) error {
	if e := ctx.Err(); e != nil {
		return e
	}
	app, win, e := n.target(ctx, w)
	if e != nil {
		return e
	}
	defer n.a.CFRelease(app)
	defer n.a.CFRelease(win)
	if e = n.setPair(ctx, win, "AXPosition", 1, nativePoint{r.X, r.Y}); e != nil {
		return e
	}
	return n.setPair(ctx, win, "AXSize", 2, nativePoint{r.Width, r.Height})
}

func (n *nativeBackend) setPair(
	ctx context.Context,
	win uintptr,
	name string,
	kind int32,
	p nativePoint,
) error {
	if e := ctx.Err(); e != nil {
		return e
	}
	v := n.a.AXValueCreate(kind, unsafe.Pointer(&p))
	if v == 0 {
		return fmt.Errorf("create AX geometry")
	}
	defer n.a.CFRelease(v)
	return n.a.set(ctx, win, name, v)
}
