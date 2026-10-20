package dictate

import (
	"bufio"
	"context"
	"errors"
	"io"
	"sync"
	"time"

	"github.com/cirocosta/ev/internal/voice/audio"
)

type command struct {
	finish bool
	err    error
}

func (c command) abort() error {
	if c.err != nil {
		return c.err
	}
	return context.Canceled
}

func readCommands(ctx context.Context, in io.Reader) <-chan command {
	commands := make(chan command, 1)
	go func() {
		scanner := bufio.NewScanner(in)
		scanner.Buffer(make([]byte, 64), 64)
		for scanner.Scan() {
			cmd := parseCommand(scanner.Text())
			if !sendCommand(ctx, commands, cmd) {
				return
			}
			if !cmd.finish {
				return
			}
		}
		cmd := command{}
		if scanner.Err() != nil {
			cmd.err = errors.New("dictation control pipe failed; restart ev-view")
		}
		sendCommand(ctx, commands, cmd)
	}()
	return commands
}

func sendCommand(ctx context.Context, commands chan<- command, cmd command) bool {
	select {
	case <-ctx.Done():
		return false
	case commands <- cmd:
		return true
	}
}

func parseCommand(line string) command {
	switch line {
	case "finish":
		return command{finish: true}
	case "cancel":
		return command{}
	default:
		return command{err: errors.New("invalid dictation control; restart ev-view")}
	}
}

type stopper struct {
	once    sync.Once
	capture audio.Capture
	done    chan struct{}
	err     error
}

func newStopper(capture audio.Capture) *stopper {
	return &stopper{capture: capture, done: make(chan struct{})}
}

func (s *stopper) start() {
	s.once.Do(func() { go func() { s.err = s.capture.Stop(); close(s.done) }() })
}

type outcome struct {
	text string
	err  error
}

type attempt struct {
	capture   audio.Capture
	stop      *stopper
	commands  <-chan command
	updates   *updates
	result    <-chan outcome
	encode    func(any) error
	limits    dependencies
	finishing bool
	deadline  time.Time
}

func (s *attempt) listen(ctx context.Context) (string, error) {
	timer := time.NewTimer(s.limits.recording)
	defer timer.Stop()
	for {
		var err error
		select {
		case <-ctx.Done():
			return "", context.Canceled
		case cmd := <-s.commands:
			err = s.release(cmd, timer)
		case <-timer.C:
			err = s.limit(timer)
		case <-s.capture.Failure():
			return "", s.capture.Err()
		case result := <-s.result:
			return s.finish(ctx, result)
		case <-s.updates.changed:
			err = s.updates.flush(s.encode)
		}
		if err != nil {
			return "", err
		}
	}
}

func (s *attempt) limit(timer *time.Timer) error {
	if s.finishing {
		return phaseTimeout()
	}
	if err := s.encode(event{Type: "finishing"}); err != nil {
		return err
	}
	return s.release(command{finish: true}, timer)
}

func (s *attempt) release(cmd command, timer *time.Timer) error {
	if !cmd.finish {
		return cmd.abort()
	}
	if s.finishing {
		return nil
	}
	s.finishing = true
	s.stop.start()
	s.deadline = time.Now().Add(s.limits.finishing)
	timer.Reset(s.limits.finishing)
	return nil
}

func phaseTimeout() error {
	return errors.New("dictation did not finish in time; your draft is unchanged, try again")
}

func (s *attempt) finish(ctx context.Context, result outcome) (string, error) {
	if result.err != nil {
		return "", result.err
	}
	if !s.finishing {
		return "", errors.New("dictation ended before release; try again")
	}
	timer := time.NewTimer(time.Until(s.deadline))
	defer timer.Stop()
	for {
		select {
		case <-ctx.Done():
			return "", context.Canceled
		case <-timer.C:
			return "", phaseTimeout()
		case cmd := <-s.commands:
			if !cmd.finish {
				return "", cmd.abort()
			}
		case <-s.stop.done:
			return s.confirm(ctx, result.text)
		}
	}
}

func (s *attempt) confirm(ctx context.Context, text string) (string, error) {
	if ctx.Err() != nil {
		return "", context.Canceled
	}
	select {
	case cmd := <-s.commands:
		if !cmd.finish {
			return "", cmd.abort()
		}
	default:
	}
	if err := s.capture.Err(); err != nil {
		return "", err
	}
	return text, s.stop.err
}
