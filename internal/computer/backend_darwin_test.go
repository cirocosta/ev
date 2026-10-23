//go:build darwin

package computer

import (
	"testing"
	"unicode/utf16"
	"unsafe"
)

func TestNativeBindingsLoadWithoutObservationOrInput(t *testing.T) {
	if _, err := newBackend(); err != nil {
		t.Fatal(err)
	}
}

func TestNativePostOneEvent(t *testing.T) {
	for _, kind := range []string{"move", "down", "up", "drag", "key_down", "key_up", "text_down", "text_up", "scroll"} {
		t.Run(kind, func(t *testing.T) {
			posts := 0
			flags := uint64(0)
			released := 0
			located := false
			a := &nativeAPI{
				CGEventSetLocation: func(_ uintptr, p nativePoint) {
					located = true
					if p != (nativePoint{42, 84}) {
						t.Fatalf("location=%v", p)
					}
				},
				CFRelease: func(uintptr) { released++ },
				CGEventSourceCreate: func(state int32) uintptr {
					if state != -1 {
						t.Fatal("source inherits system state")
					}
					return 1
				},
				CGEventCreateMouseEvent:        func(uintptr, uint32, nativePoint, uint32) uintptr { return 2 },
				CGEventCreateKeyboardEvent:     func(uintptr, uint16, bool) uintptr { return 2 },
				CGEventCreateScrollWheelEvent2: func(uintptr, uint32, uint32, int32, int32, int32) uintptr { return 2 },
				CGEventKeyboardSetUnicodeString: func(_ uintptr, count uint64, p *uint16) {
					got := utf16.Decode(unsafe.Slice(p, int(count)))
					if string(got) != "a😀" {
						t.Fatalf("Unicode=%q", string(got))
					}
				},
				CGEventSetIntegerValueField: func(uintptr, uint32, int64) {},
				CGEventSetFlags:             func(_ uintptr, f uint64) { flags = f },
				CGEventPost: func(tap uint32, _ uintptr) {
					if tap != 0 {
						t.Fatal("not HID tap")
					}
					posts++
				},
			}
			n := nativeBackend{a}
			if e := n.post(
				input{kind: kind, text: "a😀", flags: 1 << 20, point: Point{42, 84}},
			); e != nil {
				t.Fatal(e)
			}
			if kind == "scroll" && !located {
				t.Fatal("scroll has no target location")
			}
			if posts != 1 || released != 2 || flags != 1<<20 {
				t.Fatalf("posts=%d releases=%d flags=%x", posts, released, flags)
			}
		})
	}
}

func TestNativeHeldUsesPhysicalState(t *testing.T) {
	a := &nativeAPI{CGEventSourceFlagsState: func(state int32) uint64 {
		if state != 1 {
			t.Fatal(state)
		}
		return 0
	}, CGEventSourceButtonState: func(state int32, b uint32) bool {
		if state != 1 {
			t.Fatal(state)
		}
		return b == 4
	}}
	n := nativeBackend{a}
	held, e := n.held()
	if e != nil || !held {
		t.Fatalf("held=%v error=%v", held, e)
	}
}

func TestAXAbsentRejectsTimeout(t *testing.T) {
	if absentAX(axReadError{"AXSheets", -25204}) {
		t.Fatal("timeout treated as absent")
	}
	if !absentAX(axReadError{"AXSheets", -25205}) {
		t.Fatal("unsupported attribute not recognized")
	}
}
