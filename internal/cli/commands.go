package cli

import (
	"bytes"
	"cmp"
	"strings"

	"github.com/cirocosta/ev/internal/session"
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

// command runs a slash command. Commands that call the server run off the
// terminal goroutine and act when the answer arrives.
func (s *attachment) command(line string) {
	fields := strings.Fields(line)
	client := s.ui.target.client
	switch fields[0] {
	case "/help":
		s.ui.print("%s", commandHelp)
	case "/quit", "/exit":
		s.done = true
	case "/close":
		s.async(func() error { return client.Close(s.ctx, s.id) }, func(err error) {
			s.report(err)
			s.ui.closed, s.done = err == nil, err == nil
		})
	case "/new":
		s.newSession()
	case "/resume":
		s.resumeSession(fields[1:])
	default:
		s.ui.print("ev: unknown command %s; /help lists them\n", fields[0])
	}
}

func (s *attachment) newSession() {
	o := *s.ui.opts
	o.cwd = s.state.Session.Cwd
	var info session.Info
	s.async(func() (err error) {
		info, err = s.ui.app.create(s.ctx, s.ui.target, &o)
		return err
	}, func(err error) {
		s.report(err)
		if err == nil {
			s.next, s.done = info.ID, true
		}
	})
}

func (s *attachment) resumeSession(args []string) {
	if len(args) == 0 {
		var infos []session.Info
		s.async(func() (err error) {
			infos, err = s.ui.target.client.List(s.ctx)
			return err
		}, func(err error) {
			s.report(err)
			if err == nil {
				s.listSessions(infos)
			}
		})
		return
	}
	var info session.Info
	s.async(func() (err error) {
		info, err = s.ui.app.find(s.ctx, s.ui.target, s.ui.opts, args[0])
		return err
	}, func(err error) {
		s.report(err)
		if err == nil && info.ID != s.id {
			s.next, s.done = info.ID, true
		}
	})
}

func (s *attachment) listSessions(infos []session.Info) {
	var out bytes.Buffer
	_ = writeSessions(&out, tag(cmp.Or(s.ui.target.name, "local"), infos))
	s.ui.print("%sswitch with: /resume ID\n", out.String())
}
