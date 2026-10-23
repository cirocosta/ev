//go:build darwin

package computer

import (
	"context"
	"fmt"
	"reflect"
	"sync"
	"unsafe"

	"github.com/ebitengine/purego"
)

type nativeAPI struct {
	CFRelease                        func(uintptr)
	CFRetain                         func(uintptr) uintptr
	CFGetTypeID                      func(uintptr) uintptr
	CFStringGetTypeID                func() uintptr
	CFNumberGetTypeID                func() uintptr
	CFArrayGetTypeID                 func() uintptr
	CFDictionaryGetTypeID            func() uintptr
	CFBooleanGetTypeID               func() uintptr
	CFBooleanGetValue                func(uintptr) bool
	CFStringCreateWithCString        func(uintptr, string, uint32) uintptr
	CFStringGetCString               func(uintptr, *byte, int64, uint32) bool
	CFNumberGetValue                 func(uintptr, int32, unsafe.Pointer) bool
	CFDictionaryGetValue             func(uintptr, uintptr) uintptr
	CFArrayGetCount                  func(uintptr) int64
	CFArrayGetValueAtIndex           func(uintptr, int64) uintptr
	CGWindowLevelForKey              func(int32) int32
	CGWindowListCopyWindowInfo       func(uint32, uint32) uintptr
	CGSessionCopyCurrentDictionary   func() uintptr
	CGPreflightScreenCaptureAccess   func() bool
	CGPreflightPostEventAccess       func() bool
	AXIsProcessTrusted               func() bool
	AXUIElementCreateApplication     func(int32) uintptr
	AXUIElementCreateSystemWide      func() uintptr
	AXUIElementCopyElementAtPosition func(uintptr, float32, float32, *uintptr) int32
	AXUIElementGetPid                func(uintptr, *int32) int32
	AXUIElementSetMessagingTimeout   func(uintptr, float32) int32
	AXUIElementCopyAttributeValue    func(uintptr, uintptr, *uintptr) int32
	AXUIElementSetAttributeValue     func(uintptr, uintptr, uintptr) int32
	AXUIElementPerformAction         func(uintptr, uintptr) int32
	AXUIElementGetTypeID             func() uintptr
	AXValueGetTypeID                 func() uintptr
	AXValueGetValue                  func(uintptr, int32, unsafe.Pointer) bool
	AXValueCreate                    func(int32, unsafe.Pointer) uintptr
	CGEventSourceCreate              func(int32) uintptr
	CGEventSourceFlagsState          func(int32) uint64
	CGEventSourceButtonState         func(int32, uint32) bool
	CGEventCreateMouseEvent          func(uintptr, uint32, nativePoint, uint32) uintptr
	CGEventCreateKeyboardEvent       func(uintptr, uint16, bool) uintptr
	CGEventKeyboardSetUnicodeString  func(uintptr, uint64, *uint16)
	CGEventCreateScrollWheelEvent2   func(uintptr, uint32, uint32, int32, int32, int32) uintptr
	CGEventSetLocation               func(uintptr, nativePoint)
	CGEventSetFlags                  func(uintptr, uint64)
	CGEventSetIntegerValueField      func(uintptr, uint32, int64)
	CGEventPost                      func(uint32, uintptr)
}
type (
	nativePoint   struct{ X, Y float64 }
	nativeBackend struct{ a *nativeAPI }
)

var (
	nativeOnce     sync.Once
	nativeBindings nativeAPI
	nativeErr      error
	nativeTrue     uintptr
)

func newBackend() (backend, error) {
	nativeOnce.Do(func() { nativeErr = loadNative(&nativeBindings) })
	if nativeErr != nil {
		return nil, nativeErr
	}
	return &nativeBackend{&nativeBindings}, nil
}

func loadNative(a *nativeAPI) (err error) {
	defer func() {
		if r := recover(); r != nil {
			err = fmt.Errorf("bind macOS computer APIs: %v", r)
		}
	}()
	handles := make([]uintptr, 0, 2)
	for _, path := range []string{"/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation", "/System/Library/Frameworks/ApplicationServices.framework/ApplicationServices"} {
		h, e := purego.Dlopen(path, purego.RTLD_NOW|purego.RTLD_LOCAL)
		if e != nil {
			return fmt.Errorf("load macOS computer APIs: %w", e)
		}
		handles = append(handles, h)
	}
	sym, e := purego.Dlsym(handles[0], "kCFBooleanTrue")
	if e != nil {
		return e
	}
	// copy the foreign global through libc instead of making a Go pointer from
	// an integer address; the CF constant lives for the process lifetime.
	var copyPointer func(*uintptr, uintptr, uintptr) uintptr
	if err := bindNative(&copyPointer, "memcpy", handles); err != nil {
		return err
	}
	copyPointer(&nativeTrue, sym, unsafe.Sizeof(nativeTrue))
	v := reflect.ValueOf(a).Elem()
	t := v.Type()
	for i := 0; i < v.NumField(); i++ {
		if err := bindNative(v.Field(i).Addr().Interface(), t.Field(i).Name, handles); err != nil {
			return err
		}
	}
	return nil
}

func bindNative(dst any, name string, handles []uintptr) error {
	for _, h := range handles {
		sym, e := purego.Dlsym(h, name)
		if e == nil {
			purego.RegisterFunc(dst, sym)
			return nil
		}
	}
	return fmt.Errorf("macOS computer API %s unavailable; update macOS", name)
}

func (n *nativeBackend) capture(ctx context.Context, w Window) ([]byte, error) {
	return captureWindow(ctx, w)
}

func (a *nativeAPI) str(
	s string,
) uintptr {
	return a.CFStringCreateWithCString(0, s, 0x08000100)
}
func (a *nativeAPI) typed(v, id uintptr) bool { return v != 0 && a.CFGetTypeID(v) == id }
func (a *nativeAPI) text(v uintptr) string {
	if !a.typed(v, a.CFStringGetTypeID()) {
		return ""
	}
	b := make([]byte, 65536)
	if !a.CFStringGetCString(v, &b[0], int64(len(b)), 0x08000100) {
		return ""
	}
	for i, c := range b {
		if c == 0 {
			return string(b[:i])
		}
	}
	return ""
}

func (a *nativeAPI) dict(v uintptr, key string) uintptr {
	if !a.typed(v, a.CFDictionaryGetTypeID()) {
		return 0
	}
	k := a.str(key)
	if k == 0 {
		return 0
	}
	defer a.CFRelease(k)
	return a.CFDictionaryGetValue(v, k)
}

func (a *nativeAPI) number(v uintptr) (float64, bool) {
	var f float64
	if !a.typed(v, a.CFNumberGetTypeID()) {
		return 0, false
	}
	ok := a.CFNumberGetValue(v, 13, unsafe.Pointer(&f))
	return f, ok
}

func (n *nativeBackend) permissions() (Permissions, error) {
	a := n.a
	p := Permissions{
		Supported:     true,
		Accessibility: a.AXIsProcessTrusted(),
		ScreenCapture: a.CGPreflightScreenCaptureAccess(),
		PostEvents:    a.CGPreflightPostEventAccess(),
	}
	d := a.CGSessionCopyCurrentDictionary()
	if d != 0 {
		defer a.CFRelease(d)
		v := a.dict(d, "kCGSSessionOnConsoleKey")
		login := a.dict(d, "kCGSessionLoginDoneKey")
		p.GUISession = a.typed(v, a.CFBooleanGetTypeID()) && a.CFBooleanGetValue(v) &&
			a.typed(login, a.CFBooleanGetTypeID()) &&
			a.CFBooleanGetValue(login)
	}
	return p, nil
}
