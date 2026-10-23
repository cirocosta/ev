package cli

import (
	"bytes"
	"cmp"
	"errors"
	"fmt"
	"slices"
	"strings"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
)

const commandHelp = `Keys: Enter sends (and steers a running turn), Tab queues for a later
turn, Ctrl-J adds a line, Esc interrupts, Up and Down recall input,
Ctrl-C clears the draft, Ctrl-D on an empty draft detaches, Ctrl-Z suspends.

Commands:
  /new            start a new session in the same directory
  /resume [ID]    list sessions, or switch to one
  /close          end this session and leave
  /provider NAME [MODEL]
                  switch to codex, ai-model-router, openrouter, or
                  claude from the next turn on, with its default
                  model or MODEL
  /model NAME     switch the model from the next turn on
  /effort LEVEL   switch the reasoning effort from the next turn on
  /btw QUESTION   open a recorded multi-turn, tool-free aside
  /plan [on|off]  focus on an editable workspace plan; off returns to normal
  /goal OBJECTIVE keep working toward it across turns until Jev
                  verifies it; /goal pause, resume, or clear
  /voice          talk to this session through the microphone; /voice
                  status, mute, unmute, or off. Approvals stay typed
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
	case "/provider", "/model", "/effort":
		s.configure(fields[0], fields[1:])
	case "/plan":
		s.planning(fields[1:])
	case "/btw":
		s.sideQuestion(strings.TrimSpace(strings.TrimPrefix(line, "/btw")))
	case "/goal":
		s.goal(strings.TrimSpace(strings.TrimPrefix(line, "/goal")))
	case "/voice":
		s.voiceCommand(fields[1:])
	default:
		s.ui.print("ev: unknown command %s; /help lists them\n", fields[0])
	}
}

func (s *attachment) sideQuestion(question string) {
	if question == "" {
		s.ui.print("ev: usage: /btw QUESTION\n")
		return
	}
	if s.lastMessage == 0 {
		s.ui.print("ev: wait for a recorded message before creating an aside\n")
		return
	}
	var info session.Info
	request := server.AsideRequest{
		ID:    event.NewID(),
		Seq:   s.lastMessage,
		Input: event.Input{ID: event.NewID(), Mode: event.Queue, Text: question},
	}
	s.ui.print("ev: creating recorded aside from context...\n")
	s.async(func() (err error) {
		info, err = s.ui.target.client.Aside(s.ctx, s.id, request)
		return err
	}, func(err error) {
		s.report(err)
		if err == nil {
			s.next, s.done = info.ID, true
		}
	})
}

func (s *attachment) newSession() {
	o := *s.ui.opts
	o.project, o.base, o.projectRetry = "", "", ""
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
	_ = writeSessions(&out, tag(s.ui.target.host(), infos))
	s.ui.print("%sswitch with: /resume ID\n", out.String())
}

// configure switches the provider, the model, or the effort, after
// checking the choice against what the server offers.
func (s *attachment) configure(command string, args []string) {
	client := s.ui.target.client
	current := s.state.Session.Settings
	var change event.Change
	s.async(func() error {
		models, err := client.Models(s.ctx)
		if err != nil {
			return err
		}
		if change, err = settingsChange(command, args, models, current); err != nil {
			return err
		}
		return client.Configure(s.ctx, s.id, change)
	}, func(err error) {
		s.report(err)
		if err == nil {
			s.ui.print("ev: %s set to %s from the next turn\n",
				strings.TrimPrefix(command, "/"), changeText(change))
		}
	})
}

func changeText(c event.Change) string {
	if c.Provider != "" {
		return c.Provider + " with model " + c.Model
	}
	return cmp.Or(c.Model, c.Effort)
}

// goal sets the session's goal, or pauses, resumes, or clears it; with
// no words it says how the goal stands.
func (s *attachment) goal(words string) {
	change := goalChange(words)
	if change == nil {
		s.ui.print("%s\n", goalLine(s.state.Goal))
		return
	}
	client := s.ui.target.client
	s.async(func() error { return client.Goal(s.ctx, s.id, *change) }, func(err error) {
		s.report(err)
		if err == nil && change.Action == event.GoalSet {
			s.ui.print("ev: goal set; Jev judges each turn until it is done\n")
		}
	})
}

// goalChange reads the words after /goal: an action, or an objective;
// nil for none.
func goalChange(words string) *event.GoalChange {
	switch words {
	case "":
		return nil
	case event.GoalPause, event.GoalResume, event.GoalClear:
		return &event.GoalChange{Action: words}
	}
	return &event.GoalChange{Action: event.GoalSet, Objective: words}
}

// goalLine says how a goal stands in one line.
func goalLine(g *event.GoalState) string {
	if g == nil || g.Status == event.GoalCleared {
		return "ev: no goal; /goal OBJECTIVE sets one"
	}
	line := fmt.Sprintf("ev: goal %s, %d of %d turns: %s", g.Status, g.Used, g.Budget, g.Objective)
	if g.Reason != "" {
		line += " (" + g.Reason + ")"
	}
	return line
}

// settingsChange reads /provider NAME [MODEL], /model NAME, or /effort
// LEVEL for a session with settings current. An empty list from the
// server accepts any name.
func settingsChange(
	command string,
	args []string,
	models server.Models,
	current event.Settings,
) (event.Change, error) {
	switch command {
	case "/provider":
		return providerChange(args, models, current)
	case "/effort":
		effort, err := choose(command, "LEVEL", args, models.Efforts)
		return event.Change{Effort: effort}, err
	}
	model, err := choose(command, "NAME", args, models.Of(current.Provider))
	return event.Change{Model: model}, err
}

// providerChange switches to provider args[0] with its default model, or
// with model args[1].
func providerChange(
	args []string,
	models server.Models,
	current event.Settings,
) (event.Change, error) {
	if len(args) < 1 || len(args) > 2 {
		return event.Change{}, errors.New("usage: /provider NAME [MODEL]")
	}
	next, err := models.Select(current, args[0], "")
	if err != nil {
		return event.Change{}, err
	}
	if len(args) == 2 {
		if next.Model, err = choose(
			"/provider "+args[0],
			"MODEL",
			args[1:],
			models.Of(args[0]),
		); err != nil {
			return event.Change{}, err
		}
	}
	if next.Provider == current.Provider {
		return event.Change{Model: next.Model}, nil
	}
	return event.Change{Provider: next.Provider, Model: next.Model}, nil
}

// choose returns the one argument of command when it is one of choices.
func choose(command, what string, args, choices []string) (string, error) {
	if len(args) != 1 || len(choices) > 0 && !slices.Contains(choices, args[0]) {
		usage := fmt.Sprintf("usage: %s %s", command, what)
		if len(choices) > 0 {
			usage += "; one of " + strings.Join(choices, ", ")
		}
		return "", errors.New(usage)
	}
	return args[0], nil
}
