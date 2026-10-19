// adapted from Maple internal/voiceaudio/audioqueue_test.go at 8df85d3.
package audio

import (
	"bytes"
	"errors"
	"fmt"
	"sync/atomic"
	"testing"
	"unsafe"
)

var fakeQueueHandle atomic.Uintptr

type fakeQueue struct {
	api     queueAPI
	handle  uintptr
	slot    uintptr
	format  queueFormat
	data    [][]byte
	buffers []*queueBuffer
	calls   []string
	failure string
}

func newFakeQueue(failure string) *fakeQueue {
	f := &fakeQueue{failure: failure, handle: fakeQueueHandle.Add(1)}
	status := func(call string) int32 {
		f.calls = append(f.calls, call)
		if call == failure {
			return -1234
		}
		return 0
	}
	create := func(format *queueFormat, _ uintptr, slot, _, _ uintptr, _ uint32, handle *uintptr) int32 {
		f.format, f.slot = *format, slot
		if err := status("create"); err != 0 {
			return err
		}
		*handle = f.handle
		return 0
	}
	f.api = queueAPI{
		newOutput: create, newInput: create,
		allocate: func(_ uintptr, size uint32, out **queueBuffer) int32 {
			if err := status(fmt.Sprintf("allocate%d", len(f.buffers))); err != 0 {
				return err
			}
			data := make([]byte, size)
			buffer := &queueBuffer{Capacity: size, Data: unsafe.Pointer(&data[0])}
			f.data = append(f.data, data)
			f.buffers = append(f.buffers, buffer)
			*out = buffer
			return 0
		},
		enqueue: func(_ uintptr, _ *queueBuffer, _ uint32, _ unsafe.Pointer) int32 {
			return status(fmt.Sprintf("enqueue%d", len(f.calls)))
		},
		start: func(uintptr, unsafe.Pointer) int32 { return status("start") },
		stop: func(uintptr, uint8) int32 {
			statusCode := status("stop")
			// a synchronous stop may dispatch callbacks before returning.
			for _, b := range f.buffers {
				queueOutputCallback(f.slot, f.handle, b)
			}
			return statusCode
		},
		dispose: func(uintptr, uint8) int32 { return status("dispose") },
	}
	return f
}

func TestAudioQueueABILayout(t *testing.T) {
	f, b := queueFormat{}, queueBuffer{}
	if unsafe.Sizeof(f) != 40 || unsafe.Offsetof(f.Reserved) != 36 ||
		unsafe.Sizeof(b) != 56 || unsafe.Offsetof(b.Data) != 8 || unsafe.Offsetof(b.Size) != 16 ||
		unsafe.Offsetof(b.UserData) != 24 || unsafe.Offsetof(b.PacketCapacity) != 32 ||
		unsafe.Offsetof(b.PacketDescriptions) != 40 || unsafe.Offsetof(b.PacketCount) != 48 {
		t.Fatal("AudioToolbox ABI layout changed")
	}
	format := pcmQueueFormat()
	if format.SampleRate != 24000 || format.FormatID != 0x6c70636d || format.FormatFlags != 12 ||
		format.BytesPerPacket != 2 || format.BytesPerFrame != 2 || format.FramesPerPacket != 1 ||
		format.ChannelsPerFrame != 1 || format.BitsPerChannel != 16 {
		t.Fatalf("unsupported Maple stream format: %+v", format)
	}
}

func TestAudioQueueRollbackAndSlotRelease(t *testing.T) {
	// create, allocation and enqueue failures at both buffers must dispose once.
	for _, failure := range []string{"create", "allocate0", "enqueue2", "allocate1", "enqueue4"} {
		t.Run(failure, func(t *testing.T) {
			f := newFakeQueue(failure)
			_, err := newQueueDevice(
				&f.api,
				nativePlayback,
				func([]byte, []byte, uint32) { t.Fatal("rollback rendered") },
				newQueueFailure(),
			)
			if err == nil {
				t.Fatal("failure accepted")
			}
			if queueDevices[f.slot-1].Load() != nil {
				t.Fatal("failed queue retained callback slot")
			}
			want := []string{"create"}
			if failure != "create" {
				want = append(want, "stop", "dispose")
			}
			if failure != "create" &&
				(f.calls[len(f.calls)-2] != "stop" || f.calls[len(f.calls)-1] != "dispose") {
				t.Fatalf("unjoined rollback: %v; expected %v", f.calls, want)
			}
		})
	}
}

func TestAudioQueueIndependentPCMCallbacksAndJoinedDisposal(t *testing.T) {
	for _, kind := range []nativeDeviceKind{nativePlayback, nativeCapture} {
		t.Run(fmt.Sprint(kind), func(t *testing.T) {
			f := newFakeQueue("")
			calls := 0
			native, err := newQueueDevice(&f.api, kind, func(out, in []byte, frames uint32) {
				calls++
				if kind == nativePlayback {
					if len(in) != 0 || len(out) != nativeBufferBytes ||
						frames != uint32(nativeBufferSamples) {
						t.Fatal("invalid output callback")
					}
					for i := range out {
						out[i] = 7
					}
				} else if len(out) != 0 || !bytes.Equal(in, []byte{1, 2, 3, 4}) || frames != 2 {
					t.Fatal("invalid capture callback")
				}
			}, newQueueFailure())
			if err != nil {
				t.Fatal(err)
			}
			d := native.(*queueDevice)
			if err := d.Start(); err != nil {
				t.Fatal(err)
			}
			if kind == nativePlayback {
				queueOutputCallback(f.slot, f.handle, f.buffers[0])
				if !bytes.Equal(f.data[0], bytes.Repeat([]byte{7}, nativeBufferBytes)) {
					t.Fatal("rendered PCM not in native buffer")
				}
			} else {
				copy(f.data[0], []byte{1, 2, 3, 4})
				f.buffers[0].Size = 4
				queueInputCallback(f.slot, f.handle, f.buffers[0], nil, 2, nil)
			}
			if calls != 1 {
				t.Fatalf("callback count=%d", calls)
			}
			if err := d.Uninit(); err != nil {
				t.Fatal(err)
			}
			queueOutputCallback(f.slot, f.handle, f.buffers[0])
			if calls != 1 || queueDevices[f.slot-1].Load() != nil {
				t.Fatal("callback outlived joined teardown")
			}
		})
	}
}

func TestAudioQueueDisposeFailureRetainsDisabledState(t *testing.T) {
	f := newFakeQueue("dispose")
	native, err := newQueueDevice(
		&f.api,
		nativePlayback,
		func([]byte, []byte, uint32) { t.Fatal("disposed callback rendered") },
		newQueueFailure(),
	)
	if err != nil {
		t.Fatal(err)
	}
	d := native.(*queueDevice)
	if d.Uninit() == nil || queueDevices[f.slot-1].Load() != d {
		t.Fatal("failed disposal lost queue state")
	}
	queueOutputCallback(f.slot, f.handle, f.buffers[0])
	// the fake owns no foreign callbacks; release retained state after checking it.
	queueDevices[f.slot-1].Store(nil)
}

func TestAudioQueueRejectsInvalidCaptureLength(t *testing.T) {
	f := newFakeQueue("")
	native, err := newQueueDevice(
		&f.api,
		nativeCapture,
		func([]byte, []byte, uint32) { t.Fatal("invalid PCM admitted") },
		newQueueFailure(),
	)
	if err != nil {
		t.Fatal(err)
	}
	d := native.(*queueDevice)
	f.buffers[0].Size = uint32(nativeBufferBytes + 2)
	queueInputCallback(f.slot, f.handle, f.buffers[0], nil, 0, nil)
	if err := d.Uninit(); err == nil {
		t.Fatal("invalid PCM not reported at close")
	}
}

func TestAudioQueueInterruptDiscardsSubmittedPCM(t *testing.T) {
	f := newFakeQueue("")
	calls := 0
	native, err := newQueueDevice(&f.api, nativePlayback, func(out, _ []byte, _ uint32) {
		calls++
		for i := range out {
			out[i] = 9
		}
	}, newQueueFailure())
	if err != nil {
		t.Fatal(err)
	}
	d := native.(*queueDevice)
	if err := d.Start(); err != nil {
		t.Fatal(err)
	}
	queueOutputCallback(f.slot, f.handle, f.buffers[0])
	before := len(f.calls)
	d.Interrupt()
	if calls != 1 {
		t.Fatal("stop re-entered renderer while discarding queued PCM")
	}
	for _, pcm := range f.data {
		if !bytes.Equal(pcm, make([]byte, nativeBufferBytes)) {
			t.Fatal("submitted PCM survived interruption")
		}
	}
	if got := f.calls[before:]; len(got) != len(f.buffers)+2 || got[0] != "stop" ||
		got[len(got)-1] != "start" {
		t.Fatalf("interrupt did not stop/refill/restart: %v", got)
	}
	queueOutputCallback(f.slot, f.handle, f.buffers[0])
	if calls != 2 {
		t.Fatal("playback did not resume")
	}
	if err := d.Uninit(); err != nil {
		t.Fatal(err)
	}
	before = len(f.calls)
	d.Interrupt()
	if len(f.calls) != before {
		t.Fatal("interrupt used disposed queue")
	}
}

func TestDesktopStartupPreservesRollbackError(t *testing.T) {
	startErr, closeErr := errors.New("start failed"), errors.New("dispose failed")
	d := newDesktop()
	count := 0
	err := d.openNative(func(nativeDeviceKind, nativeDataProc) (nativeDesktopDevice, error) {
		count++
		return &failingCleanupDevice{startErr: startErr, closeErr: closeErr}, nil
	})
	if count != 2 || !errors.Is(err, startErr) || !errors.Is(err, closeErr) {
		t.Fatalf("startup lost failure evidence: %v", err)
	}
}

type failingCleanupDevice struct{ startErr, closeErr error }

func (d *failingCleanupDevice) Start() error  { return d.startErr }
func (d *failingCleanupDevice) Uninit() error { return d.closeErr }
