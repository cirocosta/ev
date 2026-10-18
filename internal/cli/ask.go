package cli

import (
	"context"
	"errors"
	"fmt"
	"io"
	"strings"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/term"
)

// errTurnFailed ends ask after a turn that did not finish.
var errTurnFailed = errors.New("exit status 1")

// ask runs one turn in a new session and prints the answer. The session
// stays on the server, so it can be resumed.
func (a *app) ask(ctx context.Context, args []string) error {
	var o options
	rest, err := a.parse("ask", args, &o, nil)
	if err != nil {
		return err
	}
	prompt := strings.Join(rest, " ")
	if prompt == "" && !term.IsTerminal(a.io.In) {
		data, err := io.ReadAll(a.io.In)
		if err != nil {
			return err
		}
		prompt = strings.TrimSpace(string(data))
	}
	if prompt == "" {
		return errUsage
	}
	t, err := a.connect(ctx, &o)
	if err != nil {
		return err
	}
	info, err := a.create(ctx, t, &o)
	if err != nil {
		return err
	}
	_, _ = fmt.Fprintf(a.io.Err, "ev: session %s\n", info.ID)
	return a.runAsk(ctx, t.client, info.ID, prompt)
}

func (a *app) runAsk(ctx context.Context, c *client.Client, id, prompt string) error {
	input := event.Input{ID: event.NewID(), Mode: event.Queue, Text: prompt}
	view := term.NewView(a.io.Err, term.ViewOptions{})
	submitted := false
	err := c.Follow(ctx, client.FollowOptions{Session: id, Claim: true}, func(e event.Event) error {
		if e.Type == event.TypeLive && !submitted {
			submitted = true
			return c.Submit(ctx, id, input)
		}
		return a.askEvent(ctx, c, id, input.ID, view, e)
	})
	if errors.Is(err, errAnswered) {
		return nil
	}
	return err
}

var errAnswered = errors.New("answered")

// askEvent prints the answer to stdout and everything else to stderr, and
// ends the stream when the turn ends or the input is dropped.
func (a *app) askEvent(
	ctx context.Context,
	c *client.Client,
	id, input string,
	view *term.View,
	e event.Event,
) error {
	switch {
	case e.Type == event.TypeApproval:
		// ask has no prompt; a session in ask mode is denied changes.
		return c.Decide(ctx, id, event.Decision{
			Approval: e.Approval.ID, Reason: "ev ask cannot ask for approval",
		})
	case e.Type == event.TypeQuestion:
		// ask has no reader; the model decides on its own.
		return c.Answer(ctx, id, event.Answer{
			Question: e.Question.ID, Answers: make([]event.Reply, len(e.Question.Questions)),
		})
	case e.Type == event.TypeDiscard && e.Discard.Input == input:
		return fmt.Errorf("the input did not run: %s", e.Discard.Reason)
	case e.Type == event.TypeMessage && e.Message.Role == llm.Assistant && e.Message.Text != "":
		if len(e.Message.ToolCalls) == 0 {
			_, err := fmt.Fprintln(a.io.Out, strings.TrimSpace(e.Message.Text))
			return err
		}
	case e.Type == event.TypeMessage && e.Message.Role == llm.User:
		return nil
	case e.Type == event.TypeTurnEnd:
		if err := view.Apply(e); err != nil {
			return err
		}
		if e.TurnEnd.Status != event.Done {
			return errTurnFailed
		}
		return errAnswered
	}
	return view.Apply(e)
}
