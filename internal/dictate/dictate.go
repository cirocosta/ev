// Package dictate runs one local, reversible dictation attempt for ev-view.
package dictate

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"strings"
	"time"

	"github.com/cirocosta/ev/internal/dictate/transcription"
	"github.com/cirocosta/ev/internal/voice/audio"
)

const (
	startupLimit = 10 * time.Second
	recordLimit  = transcription.MaxRecordingDuration
	finishLimit  = 15 * time.Second
)

type event struct {
	Type  string   `json:"type"`
	Text  string   `json:"text"`
	Error string   `json:"error,omitempty"`
	Level *float64 `json:"level,omitempty"`
	// Source says what ready listens to: "microphone" or "file".
	Source string `json:"source,omitempty"`
}

type dependencies struct {
	open                          func() (audio.Capture, error)
	source                        string
	stream                        func(context.Context, <-chan transcription.Audio, func(string)) (string, error)
	startup, recording, finishing time.Duration
}

// Run speaks NDJSON to the viewer. A finish line drains accepted audio and
// requests a confirmed final transcript. EOF or cancel aborts without a final.
// The caller owns stdin; this short-lived process exits after a terminal event.
// A non-empty input is a WAV file that plays as the microphone, for tests.
func Run(
	ctx context.Context,
	in io.Reader,
	out io.Writer,
	client *transcription.Client,
	input string,
) error {
	deps := dependencies{
		open: audio.OpenCapture, source: "microphone", stream: client.Stream,
		startup: startupLimit, recording: recordLimit, finishing: finishLimit,
	}
	if input != "" {
		deps.open = func() (audio.Capture, error) { return audio.OpenCaptureFile(input) }
		deps.source = "file"
	}
	return run(ctx, in, out, deps)
}

func run(ctx context.Context, in io.Reader, out io.Writer, deps dependencies) error {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	commands := readCommands(ctx, in)
	encode := json.NewEncoder(out).Encode
	capture, err := startCapture(ctx, commands, deps)
	if err != nil {
		return terminal(encode, "", err)
	}
	stop := newStopper(capture)
	defer stop.start()
	if err := encode(event{Type: "ready", Source: deps.source}); err != nil {
		return err
	}
	updates := newUpdates()
	result := transcribe(ctx, capture, deps.stream, updates)
	s := attempt{
		capture: capture, stop: stop, commands: commands, updates: updates,
		result: result, encode: encode, limits: deps,
	}
	text, err := s.listen(ctx)
	// a terminal result can win the select while its last preview is pending.
	// deliver that preview first so the viewer can keep it on failure.
	if !errors.Is(err, context.Canceled) {
		if flushErr := updates.flush(encode); flushErr != nil {
			return flushErr
		}
	}
	return terminal(encode, text, err)
}

func terminal(encode func(any) error, text string, err error) error {
	if errors.Is(err, context.Canceled) {
		return nil
	}
	if err != nil {
		return encode(event{Type: "error", Error: nextStep(err.Error())})
	}
	return encode(event{Type: "final", Text: text})
}

// nextStep ends an error the viewer shows with what to do, unless it
// says so already.
func nextStep(message string) string {
	for _, step := range []string{"try again", "codex login", "System Settings", "restart ev-view"} {
		if strings.Contains(message, step) {
			return message
		}
	}
	return message + "; try again"
}

type opened struct {
	capture audio.Capture
	err     error
}

func startCapture(
	ctx context.Context,
	commands <-chan command,
	deps dependencies,
) (audio.Capture, error) {
	ctx, cancel := context.WithTimeout(ctx, deps.startup)
	defer cancel()
	ready := make(chan opened)
	go func() {
		capture, err := deps.open()
		select {
		case ready <- opened{capture, err}:
		case <-ctx.Done():
			if capture != nil {
				_ = capture.Stop()
			}
		}
	}()
	select {
	case <-ctx.Done():
		if errors.Is(ctx.Err(), context.Canceled) {
			return nil, context.Canceled
		}
		return nil, errors.New(
			"microphone did not start; check microphone permission in System Settings and try again",
		)
	case cmd := <-commands:
		return nil, cmd.abort()
	case result := <-ready:
		return result.capture, result.err
	}
}
