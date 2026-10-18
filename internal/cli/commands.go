package cli

import (
	"bytes"
	"context"
	"strings"

	"github.com/cirocosta/gx/internal/session"
)

const commandHelp = `Keys: Enter sends (and steers a running turn), Tab queues for a later
turn, Ctrl-J adds a line, Esc interrupts, Up and Down recall input,
Ctrl-C clears the draft, Ctrl-D detaches, Ctrl-Z suspends.

Commands:
  /new            start a new session in the same directory
  /resume [ID]    list sessions, or switch to one
  /close          end this session and leave
  /quit           detach; the session keeps running
  /help           show this help
`

// command runs a slash command.
func (s *attachment) command(ctx context.Context, line string) error {
	fields := strings.Fields(line)
	commands := map[string]func(context.Context, []string) error{
		"/help":   s.help,
		"/quit":   s.quit,
		"/exit":   s.quit,
		"/close":  s.closeSession,
		"/new":    s.newSession,
		"/resume": s.resumeSession,
	}
	run, ok := commands[fields[0]]
	if !ok {
		s.print("gx: unknown command %s; /help lists them\n", fields[0])
		return nil
	}
	return run(ctx, fields[1:])
}

func (s *attachment) help(context.Context, []string) error {
	s.print("%s", commandHelp)
	return nil
}

func (s *attachment) quit(context.Context, []string) error {
	s.done = true
	return nil
}

func (s *attachment) closeSession(ctx context.Context, _ []string) error {
	if err := s.target.client.Close(ctx, s.id); err != nil {
		s.print("gx: %v\n", err)
		return nil
	}
	s.closed, s.done = true, true
	return nil
}

func (s *attachment) newSession(ctx context.Context, _ []string) error {
	o := *s.opts
	o.cwd = s.state.Session.Cwd
	info, err := s.app.create(ctx, s.target, &o)
	if err != nil {
		s.print("gx: %v\n", err)
		return nil
	}
	s.next, s.done = info.ID, true
	return nil
}

func (s *attachment) resumeSession(ctx context.Context, args []string) error {
	if len(args) == 0 {
		infos, err := s.target.client.List(ctx)
		if err != nil {
			s.print("gx: %v\n", err)
			return nil
		}
		return s.listSessions(infos)
	}
	info, err := s.app.find(ctx, s.target, s.opts, args[0])
	if err != nil {
		s.print("gx: %v\n", err)
		return nil
	}
	if info.ID != s.id {
		s.next, s.done = info.ID, true
	}
	return nil
}

func (s *attachment) listSessions(infos []session.Info) error {
	var out bytes.Buffer
	if err := writeSessions(&out, infos); err != nil {
		return err
	}
	s.print("%s", out.String())
	s.print("switch with: /resume ID\n")
	return nil
}
