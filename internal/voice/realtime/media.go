package realtime

import (
	"errors"
	"fmt"
	"net"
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

func (s *Session) decodeMedia(decoder audioDecoder, read func() (*rtp.Packet, error)) {
	if err := s.decodePackets(decoder, read); err != nil {
		select {
		case <-s.done:
			return
		default:
		}
		err = fmt.Errorf("read voice output audio: %w", err)
		s.emit(Event{Type: EventError, Text: err.Error(), Cause: err})
	}
}

func (s *Session) decodePackets(decoder audioDecoder, read func() (*rtp.Packet, error)) error {
	b := audioPacketBuffer{
		packets:      make(map[uint16]*rtp.Packet, 4),
		frameSamples: pcmFrameSamples,
		epoch:        s.AudioEpoch(),
	}
	for {
		select {
		case <-s.done:
			return nil
		default:
		}
		if err := s.readAudioPacket(decoder, &b, read); err != nil {
			select {
			case <-s.done:
				return nil
			default:
				return err
			}
		}
	}
}

func (s *Session) readAudioPacket(
	decoder audioDecoder,
	b *audioPacketBuffer,
	read func() (*rtp.Packet, error),
) error {
	b.resetEpoch(s.AudioEpoch())
	readEpoch := b.epoch
	packet, err := read()
	select {
	case <-s.done:
		return errSessionClosed
	default:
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
		b.pending = nil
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
	*b = audioPacketBuffer{
		epoch:        epoch,
		packets:      make(map[uint16]*rtp.Packet, 4),
		frameSamples: pcmFrameSamples,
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
	if n := s.decodeAndEmit(
		decoder,
		next.Payload,
		false,
		b.frameSamples,
		&b.pending,
		b.epoch,
	); n > 0 {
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
		s.decodeAndEmit(decoder, next.Payload, true, missing, &b.pending, b.epoch)
	} else {
		s.decodeAndEmit(decoder, nil, false, missing, &b.pending, b.epoch)
	}
	b.expectedTimestamp += uint32(missing * 2)
	b.expected++
}

func (s *Session) decodeAndEmit(
	decoder audioDecoder,
	payload []byte,
	fec bool,
	frameSamples int,
	pending *[]byte,
	epoch uint64,
) int {
	if s.AudioEpoch() != epoch {
		*pending = nil
		return 0
	}
	pcm := make([]int16, maxOpusFrameSamples)
	if len(payload) == 0 || fec {
		pcm = pcm[:frameSamples]
	}
	n, err := decoder.Decode(payload, pcm, len(pcm), fec && len(payload) != 0)
	if s.AudioEpoch() != epoch {
		*pending = nil
		return 0
	}
	if err != nil || n <= 0 || n > len(pcm) {
		return 0
	}
	data := make([]byte, n*2)
	for i := range n {
		data[2*i], data[2*i+1] = byte(pcm[i]), byte(uint16(pcm[i])>>8)
	}
	*pending = append(*pending, data...)
	for len(*pending) >= pcmFrameBytes {
		s.emitAudio(append([]byte(nil), (*pending)[:pcmFrameBytes]...), epoch)
		*pending = (*pending)[pcmFrameBytes:]
	}
	return n
}

// emitAudio accepts an explicit pre-decode epoch in the media path. The
// optional default supports lifecycle-only synthetic audio injection.
func (s *Session) emitAudio(pcm []byte, epochs ...uint64) {
	epoch := s.AudioEpoch()
	if len(epochs) > 0 {
		epoch = epochs[0]
	}
	if epoch != s.AudioEpoch() {
		return
	}
	select {
	case s.audioEvents <- Event{Type: EventOutputAudio, Audio: pcm, AudioEpoch: epoch}:
	case <-s.done:
	}
}
