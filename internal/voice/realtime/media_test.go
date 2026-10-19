package realtime

import (
	"errors"
	"io"
	"testing"

	"github.com/pion/rtp"
)

type gatedDecoder struct{ entered, release chan struct{} }

func (d gatedDecoder) Decode(_ []byte, pcm []int16, _ int, _ bool) (int, error) {
	close(d.entered)
	<-d.release
	return len(pcm), nil
}

func TestInterruptDuringDecodeDropsPCMAndPartial(t *testing.T) {
	s := bareSession()
	s.audioEvents = make(chan Event, 16)
	d := gatedDecoder{make(chan struct{}), make(chan struct{})}
	b := &audioPacketBuffer{pending: []byte{9, 9}}
	joined := make(chan struct{})
	go func() { defer close(joined); s.decodeAndEmit(d, b, []byte{1}, false, pcmFrameSamples) }()
	<-d.entered
	if err := s.handleSidebandEvent(
		[]byte(`{"type":"input_audio_buffer.speech_started"}`),
	); err != nil {
		t.Fatal(err)
	}
	if e := <-s.events; e.AudioEpoch != 1 || s.AudioEpoch() != 1 {
		t.Fatal(e)
	}
	close(d.release)
	<-joined
	if len(b.pending) != 0 || len(s.audioEvents) != 0 {
		t.Fatal("interrupted decode retained PCM")
	}
}

func TestEpochResetDiscardsReorderAndPartial(t *testing.T) {
	s := bareSession()
	s.audioEvents = make(chan Event, 16)
	b := audioPacketBuffer{
		packets:      map[uint16]*rtp.Packet{1: {Payload: []byte{1}}},
		pending:      []byte{8, 8},
		seeded:       true,
		frameSamples: 480,
	}
	s.audioEpoch.Add(1)
	decoder := &fixtureDecoder{}
	s.drainAudioPackets(decoder, &b, true)
	if b.epoch != 1 || len(b.pending) != 0 || len(b.packets) != 0 || len(decoder.payloads) != 0 {
		t.Fatal("old audio state survived epoch change")
	}
}

type fixtureDecoder struct {
	payloads []byte
	fec      []bool
	plc      int
}

func (d *fixtureDecoder) Decode(payload []byte, pcm []int16, _ int, fec bool) (int, error) {
	if len(payload) == 0 {
		d.plc++
	} else {
		d.payloads = append(d.payloads, payload[0])
		d.fec = append(d.fec, fec)
	}
	for i := range min(len(pcm), pcmFrameSamples) {
		pcm[i] = 123
	}
	return min(len(pcm), pcmFrameSamples), nil
}

func TestRTPReorderAndLoss(t *testing.T) {
	for _, tc := range []struct {
		name      string
		sequences []uint16
		want      []byte
		fec       bool
	}{
		{"reorder", []uint16{1, 3, 2}, []byte{1, 2, 3}, false},
		{"fec", []uint16{1, 3, 4}, []byte{1, 3, 3, 4}, true},
		{"wrap", []uint16{65535, 1, 0}, []byte{255, 0, 1}, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			s := bareSession()
			s.audioEvents = make(chan Event, 16)
			decoder := &fixtureDecoder{}
			index := 0
			err := s.decodePackets(decoder, func() (*rtp.Packet, error) {
				if index == len(tc.sequences) {
					return nil, io.EOF
				}
				sequence := tc.sequences[index]
				index++
				return &rtp.Packet{
					Header:  rtp.Header{SequenceNumber: sequence, Timestamp: uint32(index * 960)},
					Payload: []byte{byte(sequence)},
				}, nil
			})
			if !errors.Is(err, io.EOF) {
				t.Fatalf("decode error=%v, want EOF", err)
			}
			if string(decoder.payloads) != string(tc.want) {
				t.Fatalf("payloads=%v want=%v", decoder.payloads, tc.want)
			}
			gotFEC := false
			for _, v := range decoder.fec {
				gotFEC = gotFEC || v
			}
			if gotFEC != tc.fec {
				t.Fatalf("fec=%v want=%v", gotFEC, tc.fec)
			}
			for len(s.audioEvents) > 0 {
				if frame := <-s.audioEvents; len(frame.Audio) != pcmFrameBytes {
					t.Fatalf("frame bytes=%d", len(frame.Audio))
				}
			}
		})
	}
}
