package cli

import (
	"context"
	"errors"
	"fmt"
	"io"
	"strings"

	"github.com/cirocosta/gx/internal/client"
	"github.com/cirocosta/gx/internal/event"
	"github.com/cirocosta/gx/internal/term"
)

// errTurnFailed ends ask after a turn that did not finish.
var errTurnFailed = exitError(1)

// ask runs one turn in a new session and prints the answer. The session
// stays on the server, so it can be resumed.
func (a *app) ask(ctx context.Context, args []string) error {
	var o options
	rest, err := a.parse("ask", args, &o, nil)
	if err != nil {
		return err
	}
	prompt := strings.Join(rest, " ")
	if prompt == "" && !isTerminal(a.io.In) {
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
	_, _ = fmt.Fprintf(a.io.Err, "gx: session %s\n", info.ID)
	return a.runAsk(ctx, t.client, info.ID, prompt)
}

func (a *app) runAsk(ctx context.Context, c *client.Client, id, prompt string) error {
	clientID := randomHex(16)
	input := event.Input{ID: randomHex(16), Mode: event.Queue, Text: prompt}
	view := term.NewView(a.io.Err, term.ViewOptions{})
	submitted := false
	err := c.Follow(ctx, client.FollowOptions{Session: id, Client: clientID, Claim: true},
		func(e event.Event) error {
			if e.Type == event.TypeLive && !submitted {
				submitted = true
				return c.Submit(ctx, id, clientID, input)
			}
			return a.askEvent(ctx, c, id, clientID, view, e)
		})
	if errors.Is(err, errAnswered) {
		return nil
	}
	return err
}

var errAnswered = errors.New("answered")

// askEvent prints the answer to stdout and everything else to stderr, and
// ends the stream when the turn ends.
func (a *app) askEvent(
	ctx context.Context,
	c *client.Client,
	id, clientID string,
	view *term.View,
	e event.Event,
) error {
	switch {
	case e.Type == event.TypeApproval:
		// ask has no prompt; a session in ask mode is denied changes.
		return c.Decide(ctx, id, clientID, event.Decision{
			Approval: e.Approval.ID, Reason: "gx ask cannot ask for approval",
		})
	case e.Type == event.TypeMessage && e.Message.Role == "assistant" && e.Message.Text != "":
		if len(e.Message.ToolCalls) == 0 {
			_, err := fmt.Fprintln(a.io.Out, strings.TrimSpace(e.Message.Text))
			return err
		}
	case e.Type == event.TypeMessage && e.Message.Role == "user":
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
