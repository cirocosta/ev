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

	xterm "golang.org/x/term"

	"github.com/cirocosta/gx/internal/client"
	"github.com/cirocosta/gx/internal/event"
	"github.com/cirocosta/gx/internal/term"
)

const (
	escTimeout   = 50 * time.Millisecond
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
		return errors.New("gx needs a terminal; use gx ask in scripts")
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
		return errors.New("gx resume needs a terminal")
	}
	t, err := a.connect(ctx, &o)
	if err != nil {
		return err
	}
	info, err := a.find(ctx, t, &o, strings.Join(rest, ""))
	if err != nil {
		return err
	}
	return a.attach(ctx, t, &o, info.ID, "")
}

func (a *app) terminal() bool {
	out, ok := a.io.Out.(*os.File)
	return ok && isTerminal(a.io.In) && isTerminal(out) && a.io.Getenv("TERM") != "dumb"
}

func isTerminal(f *os.File) bool {
	return f != nil && xterm.IsTerminal(int(f.Fd()))
}

func (a *app) socketClient() *client.Client {
	return client.Socket(a.paths.socket())
}

// attach runs the terminal client on session id until the user leaves,
// switching sessions on /new and /resume.
func (a *app) attach(ctx context.Context, t target, o *options, id, prompt string) error {
	out, _ := a.io.Out.(*os.File)
	restore, err := rawMode(a.io.In, out)
	if err != nil {
		return err
	}
	width, _, _ := xterm.GetSize(int(out.Fd()))
	u := &ui{
		restore: restore,
		app:     a,
		target:  t,
		opts:    o,
		in:      a.io.In,
		out:     out,
		editor:  term.NewEditor(out, width),
		keys:    readKeys(a.io.In),
		client:  randomHex(16),
	}
	defer func() { u.restore() }()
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

// rawMode puts the terminal in raw mode with bracketed paste and returns
// the function that restores it.
func rawMode(in, out *os.File) (func(), error) {
	state, err := xterm.MakeRaw(int(in.Fd()))
	if err != nil {
		return nil, err
	}
	_, _ = out.WriteString("\x1b[?2004h")
	return func() {
		_, _ = out.WriteString("\x1b[?2004l")
		_ = xterm.Restore(int(in.Fd()), state)
	}, nil
}

// readKeys forwards terminal input until it ends.
func readKeys(in *os.File) <-chan []byte {
	keys := make(chan []byte, 64)
	go func() {
		defer close(keys)
		buffer := make([]byte, 4096)
		for {
			n, err := in.Read(buffer)
			if n > 0 {
				keys <- append([]byte(nil), buffer[:n]...)
			}
			if err != nil {
				return
			}
		}
	}()
	return keys
}

// ui is the terminal client. One goroutine runs it; network calls report
// back through results so that typing never waits on the network.
type ui struct {
	// restore returns the terminal to the state before raw mode.
	restore func()
	app     *app
	target  target
	opts    *options
	in      *os.File
	out     *os.File
	editor  *term.Editor
	keys    <-chan []byte
	client  string

	decoder term.Decoder
	escape  *time.Timer
	// closed is set when the session ended.
	closed bool
}

// goodbye clears the live region and says how the session was left.
func (u *ui) goodbye(id string) {
	u.editor.Close()
	if u.closed {
		_, _ = fmt.Fprintf(u.out, "gx: session %s closed\r\n", id[:12])
		return
	}
	remote := ""
	if u.target.name != "" {
		remote = " --remote " + u.target.name
	}
	_, _ = fmt.Fprintf(u.out,
		"gx: detached; the session keeps running. Resume with: gx resume%s %s\r\n", remote, id[:12])
}

func (u *ui) print(format string, args ...any) {
	_, _ = fmt.Fprintf(u.editor, format, args...)
}

// suspend stops the client like Ctrl-Z does in a shell.
func (u *ui) suspend() {
	u.editor.Close()
	u.restore()
	_ = syscall.Kill(0, syscall.SIGTSTP)
	if restore, err := rawMode(u.in, u.out); err == nil {
		u.restore = restore
	}
	u.editor.Draw()
}

// run attaches to one session and returns the next session to attach to,
// or "" when the user leaves.
func (u *ui) run(ctx context.Context, id, prompt string) (string, error) {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	s := newAttachment(u, id, prompt)
	events := make(chan event.Event, 256)
	ended := make(chan error, 1)
	go func() {
		ended <- u.target.client.Follow(ctx, client.FollowOptions{
			Session: id, Client: u.client, Claim: true,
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
		if err := u.step(ctx, s, events, ended, winch, ticker.C); err != nil {
			return "", err
		}
	}
	return s.next, nil
}

func (u *ui) step(
	ctx context.Context,
	s *attachment,
	events <-chan event.Event,
	ended <-chan error,
	winch <-chan os.Signal,
	ticks <-chan time.Time,
) error {
	select {
	case e := <-events:
		return s.onEvent(e)
	case data, ok := <-u.keys:
		if !ok {
			s.done = true
			return nil
		}
		return s.onKeys(ctx, u.decoder.Feed(data))
	case <-u.escapeC():
		return s.onKeys(ctx, u.decoder.Flush())
	case f := <-s.results:
		return f()
	case <-ticks:
		s.drawStatus()
	case <-winch:
		width, _, _ := xterm.GetSize(int(u.out.Fd()))
		u.editor.SetWidth(width)
	case err := <-ended:
		return fmt.Errorf("session %s: %w", s.id[:12], err)
	}
	return nil
}

// escapeC fires when a lone escape byte was not followed by more input,
// which makes it the Esc key.
func (u *ui) escapeC() <-chan time.Time {
	if !u.decoder.Pending() {
		return nil
	}
	if u.escape == nil {
		u.escape = time.NewTimer(escTimeout)
	} else {
		u.escape.Reset(escTimeout)
	}
	return u.escape.C
}
