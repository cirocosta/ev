package realtime

import (
	"encoding/binary"
	"errors"
	"fmt"
	"net"
	"slices"
	"time"

	"github.com/pion/rtp"
	"github.com/pion/webrtc/v4"
)

var errAudioReorderTimeout = errors.New("RTP reorder wait elapsed")

func (s *Session) decodeTrack(track *webrtc.TrackRemote) {
	decoder, err := newAudioDecoder()
	if err != nil {
		s.emit(Event{Type: EventError, Text: err.Error(), Cause: err})
		return
	}
	s.decodeMedia(decoder, func() (*rtp.Packet, error) {
		if err := track.SetReadDeadline(time.Now().Add(60 * time.Millisecond)); err != nil {
			return nil, err
		}
		packet, _, err := track.ReadRTP()
		var timeout net.Error
		if errors.As(err, &timeout) && timeout.Timeout() {
			return nil, errAudioReorderTimeout
		}
		return packet, err
	})
}

type audioPacketBuffer struct {
	epoch             uint64
	packets           map[uint16]*rtp.Packet
	expected          uint16
	pending           []byte
	frameSamples      int
	expectedTimestamp uint32
	started, seeded   bool
	// pcm is the decoder's output buffer, kept across epochs.
	pcm []int16
}

func (b *audioPacketBuffer) add(packet *rtp.Packet) bool {
	if !b.seeded {
		b.expected = packet.SequenceNumber
		b.seeded = true
	}
	if int16(packet.SequenceNumber-b.expected) < 0 {
		return false
	}
	b.packets[packet.SequenceNumber] = packet
	if !b.started && len(b.packets) < 3 {
		return false
	}
	b.started = true
	return true
}

// decodeMedia decodes received packets and reports a read failure that
// did not come from closing.
func (s *Session) decodeMedia(decoder audioDecoder, read func() (*rtp.Packet, error)) {
	if err := s.decodePackets(decoder, read); err != nil && !s.closing() {
		err = fmt.Errorf("read voice output audio: %w", err)
		s.emit(Event{Type: EventError, Text: err.Error(), Cause: err})
	}
}

// decodePackets decodes received packets until the session closes or a
// read fails.
func (s *Session) decodePackets(decoder audioDecoder, read func() (*rtp.Packet, error)) error {
	b := audioPacketBuffer{
		packets:      make(map[uint16]*rtp.Packet, 4),
		frameSamples: pcmFrameSamples,
		epoch:        s.AudioEpoch(),
	}
	for !s.closing() {
		if err := s.readAudioPacket(decoder, &b, read); err != nil {
			if s.closing() {
				return nil
			}
			return err
		}
	}
	return nil
}

func (s *Session) readAudioPacket(
	decoder audioDecoder,
	b *audioPacketBuffer,
	read func() (*rtp.Packet, error),
) error {
	b.resetEpoch(s.AudioEpoch())
	readEpoch := b.epoch
	packet, err := read()
	if s.closing() {
		return errSessionClosed
	}
	epochChanged := s.AudioEpoch() != readEpoch
	if epochChanged {
		b.resetEpoch(s.AudioEpoch())
	}
	if err != nil {
		if s.finishPacketRead(decoder, b, err) {
			return nil
		}
		return err
	}
	if !epochChanged && b.add(packet) {
		s.drainAudioPackets(decoder, b, false)
	}
	return nil
}

func (s *Session) finishPacketRead(decoder audioDecoder, b *audioPacketBuffer, err error) bool {
	s.drainAudioPackets(decoder, b, true)
	if len(b.pending) > 0 {
		frame := make([]byte, pcmFrameBytes)
		copy(frame, b.pending)
		s.emitAudio(frame, b.epoch)
		b.pending = b.pending[:0]
	}
	if errors.Is(err, errAudioReorderTimeout) {
		b.started = true
		return true
	}
	return false
}

// resetEpoch drops both reordered packets and partial PCM. A packet first read
// after speech-start may still belong to old speech: RTP and sideband clocks do
// not provide enough correlation here to identify such packets reliably.
func (b *audioPacketBuffer) resetEpoch(epoch uint64) {
	if b.epoch == epoch {
		return
	}
	clear(b.packets)
	*b = audioPacketBuffer{
		epoch:        epoch,
		packets:      b.packets,
		pending:      b.pending[:0],
		frameSamples: pcmFrameSamples,
		pcm:          b.pcm,
	}
}

func (s *Session) drainAudioPackets(decoder audioDecoder, b *audioPacketBuffer, force bool) {
	for len(b.packets) > 0 {
		if b.epoch != s.AudioEpoch() {
			b.resetEpoch(s.AudioEpoch())
			return
		}
		if next := b.packets[b.expected]; next != nil {
			s.decodeBufferedPacket(decoder, b, next)
			continue
		}
		if !force && len(b.packets) < 3 {
			return
		}
		s.concealBufferedPacket(decoder, b)
	}
}

func (s *Session) decodeBufferedPacket(
	decoder audioDecoder,
	b *audioPacketBuffer,
	next *rtp.Packet,
) {
	delete(b.packets, b.expected)
	if n := s.decodeAndEmit(decoder, b, next.Payload, false, b.frameSamples); n > 0 {
		b.frameSamples = n
	}
	b.expectedTimestamp = next.Timestamp + uint32(b.frameSamples*2)
	b.expected++
}

func (b *audioPacketBuffer) nearestPacket() (uint16, *rtp.Packet) {
	nearest := uint16(0xffff)
	var packet *rtp.Packet
	for sequence, p := range b.packets {
		if distance := sequence - b.expected; distance < nearest {
			nearest, packet = distance, p
		}
	}
	return nearest, packet
}

func (b *audioPacketBuffer) missingSamples(distance uint16, packet *rtp.Packet) int {
	delta := int32(packet.Timestamp - b.expectedTimestamp)
	if delta <= 0 {
		return b.frameSamples
	}
	inferred := int(delta) / (2 * int(distance))
	if inferred >= 60 && inferred <= maxOpusFrameSamples && inferred%60 == 0 {
		return inferred
	}
	return b.frameSamples
}

func (s *Session) concealBufferedPacket(decoder audioDecoder, b *audioPacketBuffer) {
	distance, packet := b.nearestPacket()
	if distance > 10 {
		b.expected += distance
		return
	}
	missing := b.missingSamples(distance, packet)
	if next := b.packets[b.expected+1]; next != nil {
		s.decodeAndEmit(decoder, b, next.Payload, true, missing)
	} else {
		s.decodeAndEmit(decoder, b, nil, false, missing)
	}
	b.expectedTimestamp += uint32(missing * 2)
	b.expected++
}

// decodeAndEmit decodes one packet, or conceals a lost one, into the
// pending PCM of b and emits each whole frame. It returns the samples
// decoded.
func (s *Session) decodeAndEmit(
	decoder audioDecoder,
	b *audioPacketBuffer,
	payload []byte,
	fec bool,
	frameSamples int,
) int {
	if s.AudioEpoch() != b.epoch {
		b.pending = b.pending[:0]
		return 0
	}
	if b.pcm == nil {
		b.pcm = make([]int16, maxOpusFrameSamples)
	}
	pcm := b.pcm
	if len(payload) == 0 || fec {
		pcm = pcm[:frameSamples]
	}
	n, err := decoder.Decode(payload, pcm, len(pcm), fec && len(payload) != 0)
	if s.AudioEpoch() != b.epoch {
		b.pending = b.pending[:0]
		return 0
	}
	if err != nil || n <= 0 || n > len(pcm) {
		return 0
	}
	for _, v := range pcm[:n] {
		b.pending = binary.LittleEndian.AppendUint16(b.pending, uint16(v))
	}
	sent := 0
	for len(b.pending)-sent >= pcmFrameBytes {
		// the device keeps each frame it plays, so each gets its own copy.
		s.emitAudio(slices.Clone(b.pending[sent:sent+pcmFrameBytes]), b.epoch)
		sent += pcmFrameBytes
	}
	b.pending = b.pending[:copy(b.pending, b.pending[sent:])]
	return n
}

// emitAudio publishes a frame decoded in epoch, unless speech started since.
func (s *Session) emitAudio(pcm []byte, epoch uint64) {
	if epoch != s.AudioEpoch() {
		return
	}
	select {
	case s.audioEvents <- Event{Type: EventOutputAudio, Audio: pcm, AudioEpoch: epoch}:
	case <-s.done:
	}
}
