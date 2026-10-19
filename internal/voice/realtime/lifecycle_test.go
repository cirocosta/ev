package realtime

import (
	"context"
	"errors"
	"testing"
	"time"
)

func bareSession() *Session {
	return &Session{
		events:      make(chan Event, 1),
		audioEvents: make(chan Event, 1),
		done:        make(chan struct{}),
		joined:      make(chan struct{}),
		finalized:   make(chan struct{}),
		writer:      make(chan struct{}, 1),
	}
}

func TestCloseBoundsJoinAndCanWaitAgain(t *testing.T) {
	s := bareSession()
	release := make(chan struct{})
	s.startWorker(func() { <-release })
	ctx, cancel := context.WithTimeout(t.Context(), 20*time.Millisecond)
	defer cancel()
	if err := s.Close(ctx); !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("close=%v", err)
	}
	close(release)
	if err := s.Close(t.Context()); err != nil {
		t.Fatal(err)
	}
	if _, ok := <-s.Events(); ok {
		t.Fatal("events not closed")
	}
	if _, ok := <-s.AudioEvents(); ok {
		t.Fatal("audio not closed")
	}
	if err := s.AppendGuidance(t.Context(), "late", false); !errors.Is(err, errSessionClosed) {
		t.Fatalf("late append=%v", err)
	}
}

func TestAudioConsumerCancellation(t *testing.T) {
	s := bareSession()
	s.audioEvents <- Event{}
	s.startWorker(func() { s.emitAudio(make([]byte, pcmFrameBytes), s.AudioEpoch()) })
	if err := s.Close(t.Context()); err != nil {
		t.Fatal(err)
	}
}

func TestWriterAdmissionCancellation(t *testing.T) {
	s := bareSession()
	s.writer <- struct{}{}
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	if err := s.AppendGuidance(ctx, "text", false); !errors.Is(err, context.Canceled) {
		t.Fatalf("append=%v", err)
	}
	if err := s.AppendAdvisory(t.Context(), "text"); !errors.Is(err, ErrAdvisoryWriterBusy) {
		t.Fatalf("advisory=%v", err)
	}
	<-s.writer
	if err := s.Close(t.Context()); err != nil {
		t.Fatal(err)
	}
}

func TestMessageValidation(t *testing.T) {
	for _, text := range []string{"", " ", string([]byte{0xff})} {
		if ValidateMessage(text) == nil {
			t.Fatalf("accepted %q", text)
		}
	}
}
