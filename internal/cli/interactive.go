package cli

import (
	"context"
	"errors"
	"fmt"
	"os"
	"os/signal"
	"strings"
	"syscall"
	"time"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/term"
)

const (
	tickInterval = 400 * time.Millisecond
	// shownTurns is how many recent turns an attach prints.
	shownTurns = 3
)

// interactive starts a session and attaches to it.
func (a *app) interactive(ctx context.Context, args []string) error {
	var o options
	rest, err := a.parse("", args, &o, nil)
	if err != nil {
		return err
	}
	if !a.terminal() {
		if len(rest) > 0 {
			return a.ask(ctx, args)
		}
		return errors.New("ev needs a terminal; use ev ask in scripts")
	}
	t, err := a.connect(ctx, &o)
	if err != nil {
		return err
	}
	info, err := a.create(ctx, t, &o)
	if err != nil {
		return err
	}
	return a.attach(ctx, t, &o, info.ID, strings.Join(rest, " "))
}

// resume attaches to an existing session.
func (a *app) resume(ctx context.Context, args []string) error {
	var o options
	rest, err := a.parse("resume", args, &o, nil)
	if err != nil {
		return err
	}
	if !a.terminal() {
		return errors.New("ev resume needs a terminal")
	}
	t, info, err := a.locate(ctx, &o, strings.Join(rest, ""))
	if err != nil {
		return err
	}
	return a.attach(ctx, t, &o, info.ID, "")
}

func (a *app) terminal() bool {
	out, ok := a.io.Out.(*os.File)
	return ok && term.IsTerminal(a.io.In) && term.IsTerminal(out) && a.io.Getenv("TERM") != "dumb"
}

// attach runs the terminal client on session id until the user leaves,
// switching sessions on /new and /resume.
func (a *app) attach(ctx context.Context, t target, o *options, id, prompt string) error {
	out, _ := a.io.Out.(*os.File)
	terminal, err := term.Open(a.io.In, out)
	if err != nil {
		return err
	}
	defer terminal.Close()
	width, lines := terminal.Size()
	u := &ui{
		app:      a,
		target:   t,
		opts:     o,
		out:      out,
		terminal: terminal,
		editor:   term.NewEditor(out, width, lines),
	}
	last := id
	for id != "" {
		last = id
		if id, err = u.run(ctx, id, prompt); err != nil {
			u.editor.Close()
			return err
		}
		prompt = ""
	}
	u.goodbye(last)
	return nil
}

// ui is the terminal client. One goroutine runs it; network calls report
// back through the attachment's results so typing never waits on them.
type ui struct {
	app      *app
	target   target
	opts     *options
	out      *os.File
	terminal *term.Terminal
	editor   *term.Editor
	// closed is set when the session ended.
	closed bool
}

// goodbye clears the live region and says how the session was left.
func (u *ui) goodbye(id string) {
	u.editor.Close()
	if u.closed {
		_, _ = fmt.Fprintf(u.out, "ev: session %s closed\r\n", event.Short(id))
		return
	}
	remote := ""
	if u.target.name != "" {
		remote = " --remote " + u.target.name
	}
	_, _ = fmt.Fprintf(
		u.out,
		"ev: detached; the session keeps running. Resume with: ev resume%s %s\r\n",
		remote,
		event.Short(id),
	)
}

func (u *ui) print(format string, args ...any) {
	_, _ = fmt.Fprintf(u.editor, format, args...)
}

func (u *ui) suspend() {
	u.editor.Close()
	u.terminal.Suspend()
	u.editor.Draw()
}

// run attaches to one session and returns the next session to attach to,
// or "" when the user leaves.
func (u *ui) run(ctx context.Context, id, prompt string) (string, error) {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	s := newAttachment(ctx, u, id, prompt)
	defer func() { _ = s.view.Close() }()
	events := make(chan event.Event, 256)
	ended := make(chan error, 1)
	go func() {
		ended <- u.target.client.Follow(ctx, client.FollowOptions{
			Session: id, Claim: true, OnConnection: s.connection,
		}, func(e event.Event) error {
			select {
			case events <- e:
				return nil
			case <-ctx.Done():
				return ctx.Err()
			}
		})
	}()
	winch := make(chan os.Signal, 1)
	signal.Notify(winch, syscall.SIGWINCH)
	defer signal.Stop(winch)
	ticker := time.NewTicker(tickInterval)
	defer ticker.Stop()
	for !s.done {
		if err := u.step(s, events, ended, winch, ticker.C); err != nil {
			return "", err
		}
	}
	if n := len(s.sending); n > 0 {
		u.print("ev: %d input(s) were still being sent and may not have reached the session\n", n)
	}
	return s.next, nil
}

func (u *ui) step(
	s *attachment,
	events <-chan event.Event,
	ended <-chan error,
	winch <-chan os.Signal,
	ticks <-chan time.Time,
) error {
	select {
	case e := <-events:
		return s.onEvent(e)
	case k, ok := <-u.terminal.Keys():
		if !ok {
			s.done = true
			return nil
		}
		s.onKey(k)
	case f := <-s.results:
		f()
	case <-ticks:
		s.drawStatus()
	case <-winch:
		u.editor.SetSize(u.terminal.Size())
	case err := <-ended:
		return fmt.Errorf("session %s: %w", event.Short(s.id), err)
	}
	return nil
}
