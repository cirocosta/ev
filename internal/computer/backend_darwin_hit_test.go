//go:build darwin

package computer

import (
	"context"
	"errors"
	"strings"
	"testing"
	"unsafe"
)

func hitTestAPI() *nativeAPI {
	a := contextTestAPI()
	names := map[uintptr]string{}
	next := uintptr(10)
	a.CFStringGetTypeID = func() uintptr { return 1 }
	a.CFRetain = func(v uintptr) uintptr { return v }
	a.CFStringCreateWithCString = func(_ uintptr, name string, _ uint32) uintptr { next++; names[next] = name; return next }
	a.CFStringGetCString = func(v uintptr, out *byte, size int64, _ uint32) bool {
		text := names[v]
		copy(unsafe.Slice(out, int(size)), text+"\x00")
		return true
	}
	a.AXUIElementCreateSystemWide = func() uintptr { return 2 }
	a.AXUIElementCopyElementAtPosition = func(_ uintptr, _, _ float32, out *uintptr) int32 { *out = 3; return 0 }
	a.AXUIElementGetPid = func(_ uintptr, out *int32) int32 { *out = 42; return 0 }
	a.AXUIElementCreateApplication = func(int32) uintptr { return 4 }
	a.CFArrayGetCount = func(uintptr) int64 { return 1 }
	a.AXUIElementCopyAttributeValue = func(_ uintptr, key uintptr, out *uintptr) int32 {
		switch names[key] {
		case "AXRole":
			next++
			names[next] = "AXWindow"
			*out = next
		case "AXTitle", "AXSheets", "AXModal":
			return -25205
		default:
			*out = 1
		}
		return 0
	}
	return a
}

func TestNativeReceiverRejectsUncertainHits(t *testing.T) {
	for _, test := range []struct {
		name   string
		change func(*nativeAPI)
		window Window
		want   string
	}{
		{"wrong PID", func(a *nativeAPI) { a.AXUIElementGetPid = func(_ uintptr, out *int32) int32 { *out = 99; return 0 } }, Window{PID: 42}, "PID"},
		{"wrong window", func(*nativeAPI) {}, Window{PID: 42, Bounds: Rect{Width: 1}}, "window does not match"},
		{"hit timeout", func(a *nativeAPI) {
			a.AXUIElementCopyElementAtPosition = func(uintptr, float32, float32, *uintptr) int32 { return -25204 }
		}, Window{PID: 42}, "AX error -25204"},
		{"unsupported", func(a *nativeAPI) {
			a.AXUIElementCopyElementAtPosition = func(uintptr, float32, float32, *uintptr) int32 { return -25208 }
		}, Window{PID: 42}, "AX error -25208"},
		{"element timeout", func(a *nativeAPI) { a.AXUIElementSetMessagingTimeout = func(uintptr, float32) int32 { return -25204 } }, Window{PID: 42}, "timeout"},
		{"ambiguous", func(a *nativeAPI) { a.CFArrayGetCount = func(uintptr) int64 { return 2 } }, Window{PID: 42}, "ambiguous"},
	} {
		t.Run(test.name, func(t *testing.T) {
			a := hitTestAPI()
			test.change(a)
			err := (&nativeBackend{a}).receiver(context.Background(), test.window, Point{})
			if err == nil || !strings.Contains(err.Error(), test.want) {
				t.Fatalf("error=%v, want %q", err, test.want)
			}
		})
	}
}

func TestNativeReceiverCanceledDoesNoWork(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if err := (&nativeBackend{&nativeAPI{}}).receiver(
		ctx,
		Window{},
		Point{},
	); !errors.Is(
		err,
		context.Canceled,
	) {
		t.Fatalf("error=%v", err)
	}
}

func TestNativeReceiverChecksCancellationAfterHit(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	a := hitTestAPI()
	a.AXUIElementCopyElementAtPosition = func(_ uintptr, _, _ float32, out *uintptr) int32 { cancel(); *out = 3; return 0 }
	a.AXUIElementGetPid = func(uintptr, *int32) int32 { t.Fatal("PID call after cancellation"); return 0 }
	if err := (&nativeBackend{a}).receiver(
		ctx,
		Window{PID: 42},
		Point{},
	); !errors.Is(
		err,
		context.Canceled,
	) {
		t.Fatalf("error=%v", err)
	}
}

func TestNativeReceiverMatchesWithoutGlobalTimeout(t *testing.T) {
	a := hitTestAPI()
	a.AXUIElementSetMessagingTimeout = func(element uintptr, _ float32) int32 {
		if element == 2 {
			t.Fatal("changed global timeout")
		}
		return 0
	}
	if err := (&nativeBackend{a}).receiver(
		context.Background(),
		Window{PID: 42},
		Point{},
	); err != nil {
		t.Fatal(err)
	}
}
