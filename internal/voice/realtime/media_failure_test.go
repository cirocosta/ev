package realtime

import (
	"errors"
	"io"
	"testing"

	"github.com/pion/rtp"
)

func TestMediaReadFailurePublishesError(t *testing.T) {
	for _, epochChange := range []bool{false, true} {
		name := "same_epoch"
		if epochChange {
			name = "changed_epoch"
		}
		t.Run(name, func(t *testing.T) {
			s := bareSession()
			cause := errors.New("RTP read failed")
			reads := 0
			s.decodeMedia(&fixtureDecoder{}, func() (*rtp.Packet, error) {
				reads++
				if reads > 1 {
					t.Fatal("read failure was swallowed")
				}
				if epochChange {
					s.audioEpoch.Add(1)
				}
				return nil, cause
			})
			select {
			case e := <-s.Events():
				if e.Type != EventError || !errors.Is(e.Cause, cause) ||
					e.Text != "read voice output audio: "+cause.Error() {
					t.Fatalf("event=%+v", e)
				}
			default:
				t.Fatal("unexpected media failure did not publish an event")
			}
		})
	}
}

func TestMediaReadShutdownIsSilent(t *testing.T) {
	for _, duringRead := range []bool{false, true} {
		name := "before_read"
		if duringRead {
			name = "during_read"
		}
		t.Run(name, func(t *testing.T) {
			s := bareSession()
			if !duringRead {
				close(s.done)
			}
			s.decodeMedia(&fixtureDecoder{}, func() (*rtp.Packet, error) {
				if !duringRead {
					t.Fatal("read after shutdown")
				}
				close(s.done)
				return nil, io.ErrClosedPipe
			})
			if len(s.events) != 0 {
				t.Fatalf("shutdown published event: %+v", <-s.events)
			}
		})
	}
}

func TestDecodePacketsTimeoutContinuesAndEOFFlushes(t *testing.T) {
	s := bareSession()
	s.audioEvents = make(chan Event, 16)
	reads := 0
	err := s.decodePackets(&fixtureDecoder{}, func() (*rtp.Packet, error) {
		reads++
		switch reads {
		case 1:
			return nil, errAudioReorderTimeout
		case 2:
			return &rtp.Packet{Header: rtp.Header{SequenceNumber: 1}, Payload: []byte{1}}, nil
		case 3:
			return nil, io.EOF
		default:
			t.Fatal("read after EOF")
			return nil, io.EOF
		}
	})
	if !errors.Is(err, io.EOF) || reads != 3 {
		t.Fatalf("err=%v reads=%d", err, reads)
	}
	if len(s.audioEvents) != 1 {
		t.Fatalf("audio frames=%d; EOF did not preserve buffered output", len(s.audioEvents))
	}
	if len(s.events) != 0 {
		t.Fatal("synthetic packet decoding published a transport event")
	}
}

func TestDecodePacketsEOFFlushesBufferedPacket(t *testing.T) {
	s := bareSession()
	s.audioEvents = make(chan Event, 16)
	reads := 0
	err := s.decodePackets(&fixtureDecoder{}, func() (*rtp.Packet, error) {
		reads++
		if reads == 1 {
			return &rtp.Packet{Header: rtp.Header{SequenceNumber: 1}, Payload: []byte{1}}, nil
		}
		if len(s.audioEvents) != 0 {
			t.Fatal("packet was not held in the reorder buffer")
		}
		return nil, io.EOF
	})
	if !errors.Is(err, io.EOF) || len(s.audioEvents) != 1 {
		t.Fatalf("err=%v audio frames=%d", err, len(s.audioEvents))
	}
}

func TestMediaUnexpectedEOFPublishesError(t *testing.T) {
	s := bareSession()
	s.decodeMedia(&fixtureDecoder{}, func() (*rtp.Packet, error) { return nil, io.EOF })
	select {
	case e := <-s.Events():
		if e.Type != EventError || !errors.Is(e.Cause, io.EOF) {
			t.Fatalf("event=%+v", e)
		}
	default:
		t.Fatal("unexpected production EOF did not publish an error")
	}
}
