package realtime

import (
	"math"
	"testing"

	"github.com/pion/rtp"
	"github.com/pion/webrtc/v4"
)

// speech returns a 20 ms frame of a 440 Hz tone, so that the codecs
// do real work.
func speech() []byte {
	pcm := make([]byte, pcmFrameBytes)
	for i := range pcmFrameSamples {
		v := int16(8000 * math.Sin(2*math.Pi*440*float64(i)/24000))
		pcm[2*i], pcm[2*i+1] = byte(v), byte(uint16(v)>>8)
	}
	return pcm
}

func BenchmarkSendAudio(b *testing.B) {
	s := bareSession()
	encoder, err := newAudioEncoder()
	if err != nil {
		b.Fatal(err)
	}
	s.encoder = encoder
	s.track, err = webrtc.NewTrackLocalStaticSample(
		webrtc.RTPCodecCapability{MimeType: webrtc.MimeTypeOpus, ClockRate: 48000, Channels: 2},
		"audio",
		"ev",
	)
	if err != nil {
		b.Fatal(err)
	}
	pcm := speech()
	b.ReportAllocs()
	for b.Loop() {
		if err := s.SendAudio(b.Context(), pcm); err != nil {
			b.Fatal(err)
		}
	}
}

func BenchmarkDecodeAudio(b *testing.B) {
	encoder, err := newAudioEncoder()
	if err != nil {
		b.Fatal(err)
	}
	samples := make([]int16, pcmFrameSamples)
	pcm := speech()
	for i := range samples {
		samples[i] = int16(uint16(pcm[2*i]) | uint16(pcm[2*i+1])<<8)
	}
	packet := make([]byte, maxOpusPacketBytes)
	n, err := encoder.Encode(samples, pcmFrameSamples, packet)
	if err != nil {
		b.Fatal(err)
	}
	decoder, err := newAudioDecoder()
	if err != nil {
		b.Fatal(err)
	}
	s := bareSession()
	s.audioEvents = make(chan Event, 1024)
	go func() {
		for range s.audioEvents {
		}
	}()
	defer close(s.audioEvents)
	var sequence uint16
	read := func() (*rtp.Packet, error) {
		sequence++
		return &rtp.Packet{
			Header:  rtp.Header{SequenceNumber: sequence, Timestamp: uint32(sequence) * 960},
			Payload: packet[:n],
		}, nil
	}
	buffer := audioPacketBuffer{
		packets:      make(map[uint16]*rtp.Packet, 4),
		frameSamples: pcmFrameSamples,
	}
	b.ReportAllocs()
	for b.Loop() {
		if err := s.readAudioPacket(decoder, &buffer, read); err != nil {
			b.Fatal(err)
		}
	}
}
