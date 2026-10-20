package audio

// adapted from Maple internal/voiceaudio/audioqueue.go at
// 8df85d31d6c4d16932075fb1537b3b859c6e5b41; diagnostics removed.
import (
	"errors"
	"fmt"
	"sync"
	"sync/atomic"
	"unsafe"
)

const (
	nativeBufferSamples = int(SampleRate) / 100
	nativeBufferBytes   = nativeBufferSamples * 2
	nativeBufferCount   = 4
	nativeQueueSlots    = 32
	enqueueDuringReset  = -66632
)

type queueFormat struct {
	SampleRate                                                                                                        float64
	FormatID, FormatFlags, BytesPerPacket, FramesPerPacket, BytesPerFrame, ChannelsPerFrame, BitsPerChannel, Reserved uint32
}
type queueBuffer struct {
	Capacity           uint32
	Data               unsafe.Pointer
	Size               uint32
	UserData           uintptr
	PacketCapacity     uint32
	PacketDescriptions unsafe.Pointer
	PacketCount        uint32
}
type queueAPI struct {
	newOutput                     func(*queueFormat, uintptr, uintptr, uintptr, uintptr, uint32, *uintptr) int32
	newInput                      func(*queueFormat, uintptr, uintptr, uintptr, uintptr, uint32, *uintptr) int32
	allocate                      func(uintptr, uint32, **queueBuffer) int32
	enqueue                       func(uintptr, *queueBuffer, uint32, unsafe.Pointer) int32
	start                         func(uintptr, unsafe.Pointer) int32
	stop                          func(uintptr, uint8) int32
	dispose                       func(uintptr, uint8) int32
	outputCallback, inputCallback uintptr
}

var queueDevices [nativeQueueSlots]atomic.Pointer[queueDevice]

const (
	failureSourceCallback int32 = iota + 1
	failureSourceCapture
	failureSourceStop
)

type queueFailure struct {
	queue    atomic.Pointer[queueDevice]
	ready    chan struct{}
	signaled atomic.Int32
}

func (f *queueFailure) signal() { f.signalSource(failureSourceCallback) }

// the first source to publish wins; its payload must be stored before signaling.
func (f *queueFailure) signalSource(source int32) {
	if f.signaled.CompareAndSwap(0, source) {
		close(f.ready)
	}
}

func newQueueFailure() *queueFailure { return &queueFailure{ready: make(chan struct{})} }
func (f *queueFailure) err() error {
	if d := f.queue.Load(); d != nil {
		return queueStatus("audio callback", d.callbackError.Load())
	}
	return nil
}

type queueDevice struct {
	api                *queueAPI
	handle             uintptr
	slot               int
	kind               nativeDeviceKind
	callback           nativeDataProc
	buffers            [nativeBufferCount]*queueBuffer
	closing, suspended atomic.Bool
	callbackError      atomic.Int32
	stopGeneration     atomic.Uint64
	failure            *queueFailure
	controlMu          sync.Mutex
}

func pcmQueueFormat() queueFormat {
	return queueFormat{
		SampleRate:       float64(SampleRate),
		FormatID:         0x6c70636d,
		FormatFlags:      12,
		BytesPerPacket:   2,
		FramesPerPacket:  1,
		BytesPerFrame:    2,
		ChannelsPerFrame: uint32(Channels),
		BitsPerChannel:   16,
	}
}

// newQueueDevice creates a queue whose terminal callback failure closes
// failure, shared by the input and output queues of one device.
func newQueueDevice(
	api *queueAPI,
	kind nativeDeviceKind,
	callback nativeDataProc,
	failure *queueFailure,
) (nativeDesktopDevice, error) {
	d := &queueDevice{api: api, slot: -1, kind: kind, callback: callback, failure: failure}
	// callbacks retain integer indices, never Go pointers. reuse follows joined disposal.
	for i := range queueDevices {
		if queueDevices[i].CompareAndSwap(nil, d) {
			d.slot = i
			break
		}
	}
	if d.slot < 0 {
		return nil, errors.New("too many open audio queues")
	}
	format := pcmQueueFormat()
	create, cb := api.newOutput, api.outputCallback
	if kind == nativeCapture {
		create, cb = api.newInput, api.inputCallback
	}
	if status := create(&format, cb, uintptr(d.slot+1), 0, 0, 0, &d.handle); status != 0 {
		queueDevices[d.slot].Store(nil)
		return nil, queueStatus("create audio queue", status)
	}
	if err := d.allocateBuffers(); err != nil {
		return nil, errors.Join(err, d.Uninit())
	}
	return d, nil
}

func (d *queueDevice) allocateBuffers() error {
	for i := range d.buffers {
		if status := d.api.allocate(
			d.handle,
			uint32(nativeBufferBytes),
			&d.buffers[i],
		); status != 0 {
			return queueStatus("allocate audio buffer", status)
		}
		b := d.buffers[i]
		if d.kind == nativePlayback {
			clear(unsafe.Slice((*byte)(b.Data), nativeBufferBytes))
			b.Size = uint32(nativeBufferBytes)
		}
		if status := d.api.enqueue(d.handle, b, 0, nil); status != 0 {
			return queueStatus("enqueue initial audio buffer", status)
		}
	}
	return nil
}

func (d *queueDevice) Start() error {
	d.controlMu.Lock()
	defer d.controlMu.Unlock()
	if d.closing.Load() {
		return errors.New("audio queue is closed")
	}
	return queueStatus("start audio queue", d.api.start(d.handle, nil))
}

func (d *queueDevice) Uninit() error {
	d.controlMu.Lock()
	defer d.controlMu.Unlock()
	d.closing.Store(true)
	d.stopGeneration.Add(1)
	// synchronous stop/dispose joins foreign callbacks before freeing buffers.
	stop := d.api.stop(d.handle, 1)
	status := d.api.dispose(d.handle, 1)
	if status == 0 {
		queueDevices[d.slot].Store(nil)
	}
	// retain disabled callback state if disposal fails.
	return errors.Join(
		queueStatus("stop audio queue", stop),
		queueStatus("dispose audio queue", status),
		queueStatus("audio callback", d.callbackError.Load()),
	)
}

func (d *queueDevice) Interrupt() {
	d.controlMu.Lock()
	defer d.controlMu.Unlock()
	if d.closing.Load() || d.kind != nativePlayback || d.callbackError.Load() != 0 {
		return
	}
	d.suspended.Store(true)
	d.stopGeneration.Add(1)
	if status := d.api.stop(d.handle, 1); status != 0 {
		d.recordCallbackError(status)
		return
	}
	for _, b := range d.buffers {
		clear(unsafe.Slice((*byte)(b.Data), nativeBufferBytes))
		b.Size = uint32(nativeBufferBytes)
		if status := d.api.enqueue(d.handle, b, 0, nil); status != 0 {
			d.recordCallbackError(status)
			return
		}
	}
	d.suspended.Store(false)
	if status := d.api.start(d.handle, nil); status != 0 {
		d.recordCallbackError(status)
	}
}

func queueStatus(op string, status int32) error {
	if status == 0 {
		return nil
	}
	return fmt.Errorf("%s: OSStatus %d", op, status)
}

func queueOutputCallback(slot, handle uintptr, b *queueBuffer) {
	if d := lookupQueue(slot, handle); d != nil {
		d.processBuffer(b)
	}
}

func queueInputCallback(
	slot, handle uintptr,
	b *queueBuffer,
	_ unsafe.Pointer,
	_ uint32,
	_ unsafe.Pointer,
) {
	if d := lookupQueue(slot, handle); d != nil {
		d.processBuffer(b)
	}
}

func lookupQueue(slot, handle uintptr) *queueDevice {
	if slot == 0 || slot > uintptr(len(queueDevices)) {
		return nil
	}
	d := queueDevices[slot-1].Load()
	if d == nil || d.handle != handle || d.closing.Load() || d.suspended.Load() {
		return nil
	}
	return d
}

func (d *queueDevice) processBuffer(b *queueBuffer) {
	if d.closing.Load() || d.suspended.Load() {
		return
	}
	size := nativeBufferBytes
	if d.kind == nativeCapture {
		size = int(b.Size)
	}
	if size > int(b.Capacity) || size&1 != 0 || b.Data == nil {
		d.recordCallbackError(-50)
		return
	}
	pcm := unsafe.Slice((*byte)(b.Data), size)
	if d.kind == nativeCapture {
		d.callback(nil, pcm, uint32(size/2))
	} else {
		d.callback(pcm, nil, uint32(size/2))
		b.Size = uint32(size)
	}
	d.enqueueCallback(b)
}

func (d *queueDevice) enqueueCallback(b *queueBuffer) {
	generation := d.stopGeneration.Load()
	if d.closing.Load() || d.suspended.Load() {
		return
	}
	status := d.api.enqueue(d.handle, b, 0, nil)
	if status == 0 {
		return
	}
	if status == enqueueDuringReset &&
		(d.closing.Load() || d.suspended.Load() || generation != d.stopGeneration.Load()) {
		return
	}
	d.recordCallbackError(status)
}

func (d *queueDevice) recordCallbackError(status int32) {
	if d.callbackError.CompareAndSwap(0, status) && d.failure.queue.CompareAndSwap(nil, d) {
		d.failure.signal()
	}
}
