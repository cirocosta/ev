package audio

import (
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"os"
	"sync"
	"sync/atomic"
	"time"
)

// Config selects the audio of a voice attachment. Empty fields use the
// native default devices; Input or Output select test sources instead,
// which never open a microphone or play sound.
type Config struct {
	// Input is a WAV file of PCM16 mono at 24 kHz that plays as the
	// microphone at real-time pace, followed by silence.
	Input string
	// Output is "none" to discard playback, or the path of a WAV file
	// that records it.
	Output string
}

// OutputNone discards playback.
const OutputNone = "none"

// maxInputBytes bounds a test input: about 17 minutes of audio.
const maxInputBytes = 48 << 20

// OpenWith opens the device cfg selects: the native one, or test sources
// when cfg names any.
func OpenWith(cfg Config) (Device, error) {
	if cfg.Input == "" && cfg.Output == "" {
		return Open()
	}
	return openFiles(cfg)
}

// fileDevice feeds a WAV file as capture and records or discards
// playback. It never fails after opening.
type fileDevice struct {
	captured chan Chunk
	muted    atomic.Bool
	stop     chan struct{}
	done     chan struct{}
	failure  chan struct{}

	mu      sync.Mutex
	out     *os.File
	written int
	closed  bool
	err     error
}

func openFiles(cfg Config) (Device, error) {
	var pcm []byte
	if cfg.Input != "" {
		var err error
		if pcm, err = readWAV(cfg.Input); err != nil {
			return nil, err
		}
	}
	d := &fileDevice{
		captured: make(chan Chunk, 8),
		stop:     make(chan struct{}),
		done:     make(chan struct{}),
		failure:  make(chan struct{}),
	}
	if cfg.Output != "" && cfg.Output != OutputNone {
		out, err := os.OpenFile(cfg.Output, os.O_RDWR|os.O_CREATE|os.O_TRUNC, 0o600)
		if err != nil {
			return nil, fmt.Errorf("open voice output: %w", err)
		}
		if _, err := out.Write(wavHeader(0)); err != nil {
			_ = out.Close()
			return nil, fmt.Errorf("write voice output: %w", err)
		}
		d.out = out
	}
	go d.feed(pcm)
	return d, nil
}

// feed publishes one frame of pcm every 20 ms, then silence, as a
// microphone would. Muted frames pass by unpublished.
func (d *fileDevice) feed(pcm []byte) {
	defer close(d.done)
	defer close(d.captured)
	ticker := time.NewTicker(20 * time.Millisecond)
	defer ticker.Stop()
	for offset := 0; ; offset += frameBytes {
		select {
		case <-d.stop:
			return
		case <-ticker.C:
		}
		frame := make([]byte, frameBytes)
		if offset < len(pcm) {
			copy(frame, pcm[offset:])
		}
		if d.muted.Load() {
			continue
		}
		select {
		case d.captured <- Chunk{frame, SampleRate, Channels, FrameSamples}:
		default:
		}
	}
}

func (d *fileDevice) Captured() <-chan Chunk   { return d.captured }
func (d *fileDevice) Failure() <-chan struct{} { return d.failure }
func (d *fileDevice) Err() error               { return nil }
func (d *fileDevice) Interrupt()               {}
func (d *fileDevice) SetMuted(muted bool)      { d.muted.Store(muted) }

func (d *fileDevice) Play(c Chunk) error {
	if err := validate(c); err != nil {
		return err
	}
	d.mu.Lock()
	defer d.mu.Unlock()
	if d.closed {
		return errors.New("audio device is closed")
	}
	if d.out == nil || d.err != nil {
		return d.err
	}
	if _, err := d.out.Write(c.Data); err != nil {
		d.err = fmt.Errorf("write voice output: %w", err)
		return d.err
	}
	d.written += len(c.Data)
	return nil
}

// Close stops capture and completes the recorded WAV file.
func (d *fileDevice) Close() error {
	d.mu.Lock()
	defer d.mu.Unlock()
	if d.closed {
		return d.err
	}
	d.closed = true
	close(d.stop)
	<-d.done
	if d.out == nil {
		return nil
	}
	_, err := d.out.WriteAt(wavHeader(d.written), 0)
	d.err = errors.Join(d.err, err, d.out.Close())
	return d.err
}

// wavHeader describes size bytes of PCM16 mono at 24 kHz.
func wavHeader(size int) []byte {
	h := make([]byte, 44)
	copy(h, "RIFF")
	binary.LittleEndian.PutUint32(h[4:], uint32(36+size))
	copy(h[8:], "WAVEfmt ")
	binary.LittleEndian.PutUint32(h[16:], 16)
	binary.LittleEndian.PutUint16(h[20:], 1)
	binary.LittleEndian.PutUint16(h[22:], Channels)
	binary.LittleEndian.PutUint32(h[24:], SampleRate)
	binary.LittleEndian.PutUint32(h[28:], SampleRate*2)
	binary.LittleEndian.PutUint16(h[32:], 2)
	binary.LittleEndian.PutUint16(h[34:], 16)
	copy(h[36:], "data")
	binary.LittleEndian.PutUint32(h[40:], uint32(size))
	return h
}

var errWAVFormat = errors.New(
	"voice input must be a WAV file of PCM16 mono at 24 kHz; " +
		"convert one with: afconvert -f WAVE -d LEI16@24000 -c 1 IN OUT.wav",
)

// readWAV returns the samples of a WAV file of PCM16 mono at 24 kHz.
func readWAV(path string) ([]byte, error) {
	f, err := os.Open(path)
	if err != nil {
		return nil, fmt.Errorf("open voice input: %w", err)
	}
	defer func() { _ = f.Close() }()
	data, err := io.ReadAll(io.LimitReader(f, maxInputBytes+1))
	if err != nil {
		return nil, fmt.Errorf("read voice input: %w", err)
	}
	if len(data) > maxInputBytes {
		return nil, errors.New("voice input is too long")
	}
	return parseWAV(data)
}

func parseWAV(data []byte) ([]byte, error) {
	if len(data) < 12 || string(data[:4]) != "RIFF" || string(data[8:12]) != "WAVE" {
		return nil, errWAVFormat
	}
	valid := false
	var pcm []byte
	for offset := 12; offset+8 <= len(data); {
		size := int(binary.LittleEndian.Uint32(data[offset+4:]))
		start := offset + 8
		if size < 0 || size > len(data)-start {
			return nil, errWAVFormat
		}
		chunk := data[start : start+size]
		switch string(data[offset : offset+4]) {
		case "fmt ":
			valid = pcm16Mono24k(chunk)
		case "data":
			pcm = chunk
		}
		offset = start + size + size%2
	}
	if !valid || len(pcm) == 0 {
		return nil, errWAVFormat
	}
	return pcm, nil
}

func pcm16Mono24k(format []byte) bool {
	return len(format) >= 16 && binary.LittleEndian.Uint16(format) == 1 &&
		binary.LittleEndian.Uint16(format[2:]) == Channels &&
		binary.LittleEndian.Uint32(format[4:]) == SampleRate &&
		binary.LittleEndian.Uint16(format[14:]) == 16
}
