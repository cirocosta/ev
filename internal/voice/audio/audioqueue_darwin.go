//go:build darwin && (arm64 || amd64)

package audio

import (
	"fmt"
	"sync"

	"github.com/ebitengine/purego"
)

// Open opens independent default input and output AudioQueues. AudioToolbox
// converts the hardware format to 24 kHz PCM16 mono. No native initialization
// occurs before Open is called.
func Open() (Device, error) {
	api, err := loadQueueAPI()
	if err != nil {
		return nil, err
	}
	d := newDesktop()
	err = d.openNative(
		func(kind nativeDeviceKind, callback nativeDataProc) (nativeDesktopDevice, error) {
			return newQueueDeviceWithFailure(api, kind, callback, d.failure)
		},
	)
	if err != nil {
		return nil, err
	}
	return d, nil
}

var loadQueueAPI = sync.OnceValues(func() (*queueAPI, error) {
	// keep the system library and shared callback trampolines for process lifetime.
	library, err := purego.Dlopen(
		"/System/Library/Frameworks/AudioToolbox.framework/AudioToolbox",
		purego.RTLD_NOW|purego.RTLD_LOCAL,
	)
	if err != nil {
		return nil, fmt.Errorf("load AudioToolbox: %w", err)
	}
	api := &queueAPI{}
	for _, binding := range []struct {
		name string
		fn   any
	}{
		{"AudioQueueNewOutput", &api.newOutput},
		{"AudioQueueNewInput", &api.newInput},
		{"AudioQueueAllocateBuffer", &api.allocate},
		{"AudioQueueEnqueueBuffer", &api.enqueue},
		{"AudioQueueStart", &api.start},
		{"AudioQueueStop", &api.stop},
		{"AudioQueueDispose", &api.dispose},
	} {
		symbol, err := purego.Dlsym(library, binding.name)
		if err != nil {
			_ = purego.Dlclose(library)
			return nil, fmt.Errorf("bind %s: %w", binding.name, err)
		}
		purego.RegisterFunc(binding.fn, symbol)
	}
	api.outputCallback = purego.NewCallback(queueOutputCallback)
	api.inputCallback = purego.NewCallback(queueInputCallback)
	return api, nil
})
