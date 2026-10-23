//go:build darwin

package computer

import (
	"fmt"
	"unicode/utf16"
)

func (n *nativeBackend) held() (bool, error) {
	// HID state excludes our private synthetic source.
	const modifiers = uint64(1<<16 | 1<<17 | 1<<18 | 1<<19 | 1<<20 | 1<<23)
	if n.a.CGEventSourceFlagsState(1)&modifiers != 0 {
		return true, nil
	}
	for b := uint32(0); b < 32; b++ {
		if n.a.CGEventSourceButtonState(1, b) {
			return true, nil
		}
	}
	return false, nil
}

func (n *nativeBackend) post(in input) error {
	// a private source prevents inherited physical modifier flags.
	source := n.a.CGEventSourceCreate(-1)
	if source == 0 {
		return fmt.Errorf("create private event source")
	}
	defer n.a.CFRelease(source)
	event, e := n.makeEvent(source, in)
	if e != nil {
		return e
	}
	if event == 0 {
		return fmt.Errorf("create %s event", in.kind)
	}
	defer n.a.CFRelease(event)
	n.a.CGEventSetFlags(event, in.flags)
	if in.kind == "scroll" {
		n.a.CGEventSetLocation(event, nativePoint{in.point.X, in.point.Y})
	}
	n.a.CGEventPost(0, event)
	return nil
}

func (n *nativeBackend) makeEvent(source uintptr, in input) (uintptr, error) {
	switch in.kind {
	case "move", "down", "up", "drag":
		return n.mouseEvent(source, in)
	case "key_down", "key_up":
		return n.a.CGEventCreateKeyboardEvent(source, in.key, in.kind == "key_down"), nil
	case "text_down", "text_up":
		return n.textEvent(source, in)
	case "scroll":
		return n.a.CGEventCreateScrollWheelEvent2(source, 0, 2, in.dy, in.dx, 0), nil
	default:
		return 0, fmt.Errorf("unsupported native input kind %q", in.kind)
	}
}

func (n *nativeBackend) mouseEvent(source uintptr, in input) (uintptr, error) {
	if in.button < 0 || in.button > 1 {
		return 0, fmt.Errorf("unsupported mouse button")
	}
	types := map[string][2]uint32{"move": {5, 5}, "down": {1, 3}, "up": {2, 4}, "drag": {6, 7}}
	e := n.a.CGEventCreateMouseEvent(
		source,
		types[in.kind][in.button],
		nativePoint{in.point.X, in.point.Y},
		uint32(in.button),
	)
	if e != 0 {
		n.a.CGEventSetIntegerValueField(e, 1, int64(in.count))
	}
	return e, nil
}

func (n *nativeBackend) textEvent(source uintptr, in input) (uintptr, error) {
	text := utf16.Encode([]rune(in.text))
	if len(text) == 0 || len(text) > 20 {
		return 0, fmt.Errorf("native text event requires 1-20 UTF-16 units")
	}
	e := n.a.CGEventCreateKeyboardEvent(source, 0, in.kind == "text_down")
	if e != 0 {
		n.a.CGEventKeyboardSetUnicodeString(e, uint64(len(text)), &text[0])
	}
	return e, nil
}
