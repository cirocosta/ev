//go:build darwin

package computer

import (
	"fmt"
	"math"

	"golang.org/x/sys/unix"
)

func (n *nativeBackend) windows() ([]Window, error) {
	a := n.a
	list := a.CGWindowListCopyWindowInfo(1, 0)
	if list == 0 {
		return nil, fmt.Errorf("list windows: no window server response")
	}
	defer a.CFRelease(list)
	if !a.typed(list, a.CFArrayGetTypeID()) {
		return nil, fmt.Errorf("list windows: invalid native array")
	}
	count := a.CFArrayGetCount(list)
	if count < 0 || count > 2048 {
		return nil, fmt.Errorf("list windows: count exceeds safety limit")
	}
	births := map[int32]string{}
	out := make([]Window, 0, count)
	for i := int64(0); i < count; i++ {
		w, ok := n.window(a.CFArrayGetValueAtIndex(list, i))
		if !ok {
			return nil, fmt.Errorf("list windows: invalid window record")
		}
		birth, seen := births[w.PID]
		if !seen {
			birth = processBirth(w.PID)
			births[w.PID] = birth
		}
		w.Birth = birth
		out = append(out, w)
	}
	return out, nil
}

func processBirth(pid int32) string {
	p, e := unix.SysctlKinfoProc("kern.proc.pid", int(pid))
	if e != nil || p == nil {
		return ""
	}
	return fmt.Sprintf("%d:%d", p.Proc.P_starttime.Sec, p.Proc.P_starttime.Usec)
}

func (n *nativeBackend) window(d uintptr) (Window, bool) {
	a := n.a
	var w Window
	id, iok := a.number(a.dict(d, "kCGWindowNumber"))
	pid, pok := a.number(a.dict(d, "kCGWindowOwnerPID"))
	layer, lok := a.number(a.dict(d, "kCGWindowLayer"))
	alpha, aok := a.number(a.dict(d, "kCGWindowAlpha"))
	if !iok || !pok || !lok || !aok || !integerRange(id, 1, math.MaxUint32) ||
		!integerRange(pid, 0, math.MaxInt32) ||
		!integerRange(layer, math.MinInt32, math.MaxInt32) ||
		!finite(alpha) {
		return w, false
	}
	w.ID = uint32(id)
	w.PID = int32(pid)
	w.Layer = int(layer)
	// the system cursor is not an occluding input surface. all other layers,
	// including unrecognized overlays, still participate in occlusion checks.
	w.Cursor = w.Layer == int(a.CGWindowLevelForKey(19))
	w.Alpha = alpha
	w.App = a.text(a.dict(d, "kCGWindowOwnerName"))
	w.Title = a.text(a.dict(d, "kCGWindowName"))
	r, ok := a.rectangle(a.dict(d, "kCGWindowBounds"))
	w.Bounds = r
	return w, ok
}

func integerRange(v, low, high float64) bool {
	return finite(v) && v >= low && v <= high && math.Trunc(v) == v
}
func finite(v float64) bool { return !math.IsNaN(v) && !math.IsInf(v, 0) }
func (a *nativeAPI) rectangle(d uintptr) (Rect, bool) {
	x, xok := a.number(a.dict(d, "X"))
	y, yok := a.number(a.dict(d, "Y"))
	w, wok := a.number(a.dict(d, "Width"))
	h, hok := a.number(a.dict(d, "Height"))
	return Rect{
		x,
		y,
		w,
		h,
	}, xok && yok && wok && hok && finite(x) && finite(y) && finite(w) && finite(h) && w >= 0 &&
		h >= 0
}
