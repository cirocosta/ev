//go:build darwin

package computer

import (
	"context"
	"errors"
	"strings"
	"testing"
	"unsafe"
)

func TestNativeCanceledContextDoesNoWork(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	n := &nativeBackend{a: &nativeAPI{}}
	for name, run := range map[string]func() error{
		"focus":   func() error { return n.focus(ctx, Window{}) },
		"focused": func() error { return n.focused(ctx, Window{}) },
		"bounds":  func() error { return n.bounds(ctx, Window{}, Rect{}) },
		"set":     func() error { return n.a.set(ctx, 1, "AXMain", 1) },
		"loop":    func() error { _, err := n.a.uniqueWindow(ctx, 1, 2048, Window{}); return err },
	} {
		t.Run(name, func(t *testing.T) {
			if err := run(); !errors.Is(err, context.Canceled) {
				t.Fatalf("error=%v", err)
			}
		})
	}
}

func contextTestAPI() *nativeAPI {
	return &nativeAPI{
		CFRelease:                      func(uintptr) {},
		CFGetTypeID:                    func(uintptr) uintptr { return 1 },
		AXUIElementGetTypeID:           func() uintptr { return 1 },
		AXValueGetTypeID:               func() uintptr { return 1 },
		CFArrayGetTypeID:               func() uintptr { return 1 },
		AXUIElementSetMessagingTimeout: func(uintptr, float32) int32 { return 0 },
		CFStringCreateWithCString:      func(uintptr, string, uint32) uintptr { return 1 },
		AXUIElementCopyAttributeValue:  func(_ uintptr, _ uintptr, out *uintptr) int32 { *out = 1; return 0 },
		AXValueGetValue:                func(uintptr, int32, unsafe.Pointer) bool { return true },
		CFArrayGetValueAtIndex:         func(uintptr, int64) uintptr { return 1 },
	}
}

func TestNativeWindowScanStopsBetweenAXCalls(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	a := contextTestAPI()
	calls := 0
	a.AXUIElementCopyAttributeValue = func(_ uintptr, _ uintptr, out *uintptr) int32 {
		calls++
		cancel()
		*out = 1
		return 0
	}
	_, err := a.uniqueWindow(ctx, 1, 2048, Window{})
	if !errors.Is(err, context.Canceled) || calls != 1 {
		t.Fatalf("calls=%d error=%v", calls, err)
	}
}

func TestNativeAmbiguousWindowsRejected(t *testing.T) {
	a := contextTestAPI()
	a.CFStringCreateWithCString = func(_ uintptr, name string, _ uint32) uintptr {
		if name == "AXTitle" {
			return 2
		}
		return 1
	}
	a.AXUIElementCopyAttributeValue = func(_ uintptr, key uintptr, out *uintptr) int32 {
		if key == 2 {
			return -25205
		}
		*out = 1
		return 0
	}
	_, err := a.uniqueWindow(context.Background(), 1, 2, Window{})
	if err == nil || !strings.Contains(err.Error(), "ambiguous") {
		t.Fatalf("error=%v", err)
	}
}

func TestNativeSetRechecksCancellationBeforeMutation(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	a := contextTestAPI()
	a.CFStringCreateWithCString = func(uintptr, string, uint32) uintptr { cancel(); return 1 }
	a.AXUIElementSetAttributeValue = func(uintptr, uintptr, uintptr) int32 { t.Fatal("mutation after cancellation"); return 0 }
	if err := a.set(ctx, 1, "AXPosition", 1); !errors.Is(err, context.Canceled) {
		t.Fatalf("error=%v", err)
	}
}

func TestNativeSheetsRejected(t *testing.T) {
	a := contextTestAPI()
	a.CFArrayGetCount = func(uintptr) int64 { return 1 }
	if err := a.noModal(
		context.Background(),
		1,
	); err == nil ||
		!strings.Contains(err.Error(), "sheets") {
		t.Fatalf("error=%v", err)
	}
}

func focusTestAPI(t *testing.T, wrongFocus bool) *nativeAPI {
	t.Helper()
	a := contextTestAPI()
	keys := map[uintptr]string{}
	var next uintptr = 100
	a.CFStringCreateWithCString = func(_ uintptr, name string, _ uint32) uintptr {
		next++
		keys[next] = name
		return next
	}
	a.AXUIElementCreateApplication = func(int32) uintptr { return 10 }
	a.CFRetain = func(v uintptr) uintptr { return v }
	a.CFBooleanGetTypeID = func() uintptr { return 1 }
	a.CFBooleanGetValue = func(uintptr) bool { return true }
	a.CFArrayGetCount = func(uintptr) int64 { return 1 }
	a.AXUIElementCopyAttributeValue = func(o, key uintptr, out *uintptr) int32 {
		switch keys[key] {
		case "AXTitle", "AXSheets", "AXModal":
			return -25205
		case "AXFocusedWindow":
			*out = 1
			if wrongFocus {
				*out = 2
			}
		case "AXPosition":
			*out = o
		default:
			*out = 1
		}
		return 0
	}
	a.AXValueGetValue = func(v uintptr, _ int32, out unsafe.Pointer) bool {
		if v == 2 {
			*(*nativePoint)(out) = nativePoint{X: 1}
		}
		return true
	}
	a.AXUIElementSetAttributeValue = func(o, key, _ uintptr) int32 {
		if o != 10 || keys[key] != "AXFrontmost" {
			return -25205 // window focus attributes are not writable.
		}
		return 0
	}
	a.AXUIElementPerformAction = func(o, key uintptr) int32 {
		if o != 1 || keys[key] != "AXRaise" {
			t.Fatalf("unexpected action: object=%d action=%s", o, keys[key])
		}
		return 0
	}
	return a
}

func TestNativeFocusWithoutWritableWindowFocus(t *testing.T) {
	a := focusTestAPI(t, false)
	sets, raises := 0, 0
	set, raise := a.AXUIElementSetAttributeValue, a.AXUIElementPerformAction
	a.AXUIElementSetAttributeValue = func(o, key, value uintptr) int32 {
		sets++
		return set(o, key, value)
	}
	a.AXUIElementPerformAction = func(o, key uintptr) int32 {
		raises++
		return raise(o, key)
	}
	n := &nativeBackend{a: a}
	ctx := context.Background()
	if err := n.focus(ctx, Window{}); err != nil {
		t.Fatalf("activate window with unsupported focus attributes: %v", err)
	}
	if err := n.focused(ctx, Window{}); err != nil {
		t.Fatalf("verify focused window: %v", err)
	}
	if sets != 1 || raises != 1 {
		t.Fatalf("activation writes=%d raises=%d, want one each", sets, raises)
	}
}

func TestNativeFocusedRejectsWrongWindow(t *testing.T) {
	n := &nativeBackend{a: focusTestAPI(t, true)}
	err := n.focused(context.Background(), Window{})
	if err == nil || !strings.Contains(err.Error(), "target window is not focused") {
		t.Fatalf("error=%v", err)
	}
}

func TestNativeFocusRechecksCancellationBeforeRaise(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	a := focusTestAPI(t, false)
	str := a.CFStringCreateWithCString
	a.CFStringCreateWithCString = func(allocator uintptr, name string, encoding uint32) uintptr {
		if name == "AXRaise" {
			cancel()
		}
		return str(allocator, name, encoding)
	}
	a.AXUIElementPerformAction = func(uintptr, uintptr) int32 {
		t.Fatal("raise after cancellation")
		return 0
	}
	n := &nativeBackend{a: a}
	if err := n.focus(ctx, Window{}); !errors.Is(err, context.Canceled) {
		t.Fatalf("error=%v", err)
	}
}
