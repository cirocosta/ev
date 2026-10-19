// Package audio provides a single native full-duplex PCM device.
// The AudioQueue backend and callback ownership rules are adapted from Maple
// internal/voiceaudio at 8df85d31d6c4d16932075fb1537b3b859c6e5b41.
// Playout follows Maple's direct output-clock renderer, not its legacy
// threshold/rebuffer queue. There is no room, mixer, or diagnostic dependency.
package audio

import (
	"errors"
	"sync"
	"sync/atomic"
)

// SampleRate, Channels, and FrameSamples define 20 ms PCM16 mono at 24 kHz.
const (
	SampleRate   uint32 = 24000
	Channels     uint16 = 1
	FrameSamples uint32 = 480
	frameBytes          = int(FrameSamples) * 2
	queueFrames         = 12
)

// Chunk is a 20 ms little-endian PCM16 mono frame. Play retains Data:
// callers must not modify it after a successful Play. Captured data belongs
// exclusively to the receiving caller.
type Chunk struct {
	Data              []byte
	SampleRate        uint32
	NumChannels       uint16
	SamplesPerChannel uint32
}

// PlaybackDropProvider reports pending frames discarded during queue overflow.
// Interrupt discards are intentional and do not contribute to this count.
type PlaybackDropProvider interface{ PlaybackDroppedFrames() uint64 }

// Device supports concurrent calls. Failure closes only on terminal native
// failure, never on normal Close; Err preserves the first such failure.
type Device interface {
	Captured() <-chan Chunk
	// Play discards the oldest pending frame on overflow, never a partial frame
	// already borrowed by the output callback. Overflow is not an error.
	Play(Chunk) error
	Interrupt()
	SetMuted(bool)
	Close() error
	Failure() <-chan struct{}
	Err() error
}

func validate(c Chunk) error {
	if c.SampleRate != SampleRate || c.NumChannels != Channels ||
		c.SamplesPerChannel != FrameSamples {
		return errors.New("unsupported audio format")
	}
	if len(c.Data) != frameBytes {
		return errors.New("invalid PCM16 frame length")
	}
	return nil
}

type nativeDeviceKind uint8

const (
	nativePlayback nativeDeviceKind = iota
	nativeCapture
)

type (
	nativeDataProc      func(out, in []byte, frames uint32)
	nativeDesktopDevice interface {
		Start() error
		Uninit() error
	}
)

type packet struct {
	data       [frameBytes]byte
	size       int
	generation uint64
}
type playbackPacket struct {
	chunk      Chunk
	generation uint64
}

type desktop struct {
	// control serializes playback mutations and shutdown, not native callbacks.
	control               sync.Mutex
	capturePublish        sync.Mutex
	closed                atomic.Bool
	muted                 atomic.Bool
	generation            atomic.Uint64
	captureGeneration     atomic.Uint64
	playbackDropped       atomic.Uint64
	playback              chan playbackPacket
	current               playbackPacket
	offset                int // output callback only
	captureInput          chan packet
	captured              chan Chunk
	stop                  chan struct{}
	done                  chan struct{}
	device, captureDevice nativeDesktopDevice
	failure               *queueFailure
	closeErr              error
}

func newDesktop() *desktop {
	d := &desktop{
		playback:     make(chan playbackPacket, queueFrames),
		captureInput: make(chan packet, 4),
		captured:     make(chan Chunk, 8),
		stop:         make(chan struct{}),
		done:         make(chan struct{}),
		failure:      newQueueFailure(),
	}
	go d.captureWorker()
	return d
}

func (d *desktop) openNative(
	init func(nativeDeviceKind, nativeDataProc) (nativeDesktopDevice, error),
) error {
	var err error
	d.device, err = init(nativePlayback, d.playbackCallback)
	if err == nil {
		d.captureDevice, err = init(nativeCapture, d.captureCallback)
	}
	// establish duplex Bluetooth routing before starting output.
	if err == nil {
		err = d.captureDevice.Start()
	}
	if err == nil {
		err = d.device.Start()
	}
	if err != nil {
		return errors.Join(err, d.Close())
	}
	return nil
}
func (d *desktop) Captured() <-chan Chunk   { return d.captured }
func (d *desktop) Failure() <-chan struct{} { return d.failure.ready }
func (d *desktop) Err() error               { return d.failure.err() }
func (d *desktop) Play(c Chunk) error {
	if err := validate(c); err != nil {
		return err
	}
	d.control.Lock()
	defer d.control.Unlock()
	if d.closed.Load() {
		return errors.New("audio device is closed")
	}
	if err := d.Err(); err != nil {
		return err
	}
	p := playbackPacket{c, d.generation.Load()}
	select {
	case d.playback <- p:
	default:
		// producers serialize on control; only the callback can make more room.
		// the callback owns current, so eviction cannot touch its partial frame.
		select {
		case <-d.playback:
			d.playbackDropped.Add(1)
		default:
		}
		d.playback <- p
	}
	return nil
}
func (d *desktop) PlaybackDroppedFrames() uint64 { return d.playbackDropped.Load() }
func (d *desktop) Interrupt() {
	d.control.Lock()
	defer d.control.Unlock()
	if d.closed.Load() {
		return
	}
	d.generation.Add(1)
	// remove all pending frames; a borrowed partial is rejected by generation.
	for {
		select {
		case <-d.playback:
		default:
			goto drained
		}
	}
drained:
	if native, ok := d.device.(interface{ Interrupt() }); ok {
		native.Interrupt()
	}
}

func (d *desktop) SetMuted(muted bool) {
	// capture publication never performs native work. mute need not wait for
	// the playback control lock during synchronous stop or disposal.
	d.capturePublish.Lock()
	defer d.capturePublish.Unlock()
	if d.closed.Load() || d.muted.Load() == muted {
		return
	}
	d.muted.Store(muted)
	d.captureGeneration.Add(1)
	// invalidate frames already published as well as queued/partial native input.
	for {
		select {
		case _, ok := <-d.captured:
			if !ok {
				return
			}
		default:
			return
		}
	}
}

func (d *desktop) Close() error {
	d.control.Lock()
	defer d.control.Unlock()
	if d.closed.Swap(true) {
		return d.closeErr
	}
	// synchronous native disposal joins callbacks before channel teardown.
	if d.captureDevice != nil {
		d.closeErr = errors.Join(d.closeErr, d.captureDevice.Uninit())
	}
	if d.device != nil {
		d.closeErr = errors.Join(d.closeErr, d.device.Uninit())
	}
	close(d.stop)
	<-d.done
	return d.closeErr
}

func (d *desktop) playbackCallback(out, _ []byte, _ uint32) {
	clear(out)
	if d.closed.Load() {
		return
	}
	generation := d.generation.Load()
	if d.current.generation != generation {
		d.current = playbackPacket{}
		d.offset = 0
	}
	d.fillPlayback(out, generation)
	// an interrupt racing this invocation must not publish the old source.
	if generation != d.generation.Load() {
		clear(out)
	}
}

// fillPlayback preserves the cursor between native demands. Queue reads remain
// bounded even when producers refill or controls invalidate generations.
func (d *desktop) fillPlayback(out []byte, generation uint64) {
	reads := 0
	for position := 0; position < len(out); {
		if d.offset == len(d.current.chunk.Data) && !d.nextPlayback(generation, &reads) {
			return
		}
		n := copy(out[position:], d.current.chunk.Data[d.offset:])
		position += n
		d.offset += n
	}
}

func (d *desktop) nextPlayback(generation uint64, reads *int) bool {
	for *reads <= queueFrames {
		select {
		case d.current = <-d.playback:
			d.offset = 0
			*reads++
		default:
			return false
		}
		if d.current.generation == generation {
			return true
		}
		d.current = playbackPacket{}
	}
	return false
}

func (d *desktop) captureCallback(_ []byte, in []byte, _ uint32) {
	generation := d.captureGeneration.Load()
	if d.closed.Load() || d.muted.Load() {
		return
	}
	for len(in) >= 2 {
		p := packet{size: min(len(in)&^1, frameBytes), generation: generation}
		copy(p.data[:], in[:p.size])
		in = in[p.size:]
		d.handoffCapture(p)
	}
}

// handoffCapture keeps recent input without waiting on the worker.
func (d *desktop) handoffCapture(p packet) {
	select {
	case d.captureInput <- p:
	default:
		select {
		case <-d.captureInput:
		default:
		}
		select {
		case d.captureInput <- p:
		default:
		}
	}
}

type captureAssembler struct {
	partial    [frameBytes]byte
	used       int
	generation uint64
}

func (d *desktop) captureWorker() {
	defer close(d.done)
	defer close(d.captured)
	var assembler captureAssembler
	for {
		select {
		case <-d.stop:
			return
		case p := <-d.captureInput:
			d.assembleCapture(&assembler, p)
		}
	}
}

func (d *desktop) assembleCapture(a *captureAssembler, p packet) {
	if p.generation != a.generation {
		a.used = 0
		a.generation = p.generation
	}
	if p.generation != d.captureGeneration.Load() || d.muted.Load() {
		a.used = 0
		return
	}
	for offset := 0; offset < p.size; {
		n := copy(a.partial[a.used:], p.data[offset:p.size])
		a.used += n
		offset += n
		if a.used == frameBytes {
			d.publishCapture(a.partial[:], a.generation)
			a.used = 0
		}
	}
}

func (d *desktop) publishCapture(pcm []byte, generation uint64) {
	c := Chunk{
		Data:              append([]byte(nil), pcm...),
		SampleRate:        SampleRate,
		NumChannels:       Channels,
		SamplesPerChannel: FrameSamples,
	}
	// serialize publication with mute transitions, off the native callback.
	d.capturePublish.Lock()
	defer d.capturePublish.Unlock()
	if d.closed.Load() || d.muted.Load() || generation != d.captureGeneration.Load() {
		return
	}
	select {
	case d.captured <- c:
	default:
	}
}
