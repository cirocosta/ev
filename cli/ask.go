package cli

import (
	"context"
	"errors"
	"fmt"
	"io"
	"strings"

	"github.com/cirocosta/ev/cli/internal/term"
	client "github.com/cirocosta/ev/sdk/go"
	"github.com/cirocosta/ev/sdk/go/event"
	llm "github.com/cirocosta/ev/sdk/go/message"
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
	var state event.State
	err := c.Follow(ctx, client.FollowOptions{Session: id, Claim: true}, func(e event.Event) error {
		var foldErr error
		if e.Seq != 0 {
			foldErr = state.Apply(e)
		}
		if foldErr != nil {
			return foldErr
		}
		if e.Type == event.TypeLive && !submitted {
			submitted = true
			return c.Submit(ctx, id, input)
		}
		if err := a.askEvent(ctx, c, id, input.ID, view, e); err != nil {
			return err
		}
		return askFinished(&state, e)
	})
	if errors.Is(err, errAnswered) {
		return nil
	}
	return err
}

var errAnswered = errors.New("answered")

// askEvent prints the answer to stdout and everything else to stderr, and
// reports failed turns or dropped input. runAsk decides when work is done.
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
	case e.Type == event.TypeMessage:
		return a.askMessage(view, e)
	case e.Type == event.TypeTurnEnd:
		if err := view.Apply(e); err != nil {
			return err
		}
		if e.TurnEnd.Status != event.Done {
			return errTurnFailed
		}
		return nil
	}
	return view.Apply(e)
}

func askFinished(state *event.State, e event.Event) error {
	if e.Type == event.TypeTurnEnd && !state.DelegationWorking() {
		return errAnswered
	}
	return nil
}

func (a *app) askMessage(view *term.View, e event.Event) error {
	m := e.Message
	if m.Role == llm.User && m.Delegation == "" {
		return nil
	}
	if m.Role == llm.Assistant && m.Text != "" && len(m.ToolCalls) == 0 {
		_, err := fmt.Fprintln(a.io.Out, strings.TrimSpace(m.Text))
		return err
	}
	return view.Apply(e)
}
