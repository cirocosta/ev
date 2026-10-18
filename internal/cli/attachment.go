package cli

import (
	"context"
	"strings"

	"github.com/cirocosta/gx/internal/client"
	"github.com/cirocosta/gx/internal/event"
	"github.com/cirocosta/gx/internal/term"
)

// attachment is the client side of one attached session: the fold of its
// log, the view that renders it, and the input on its way to the server.
type attachment struct {
	*ui
	id     string
	prompt string

	state      event.State
	view       *term.View
	replay     []event.Event
	live       bool
	controller string
	activity   string
	dots       int
	// sending holds input posted but not yet in the log, by id.
	sending map[string]string
	results chan func() error

	done bool
	next string
}

func newAttachment(u *ui, id, prompt string) *attachment {
	return &attachment{
		ui:     u,
		id:     id,
		prompt: prompt,
		view: term.NewView(
			u.editor,
			term.ViewOptions{Color: true, Markdown: markdown(u.editor)},
		),
		sending: make(map[string]string),
		results: make(chan func() error, 64),
	}
}

func (s *attachment) onEvent(e event.Event) error {
	if e.Seq != 0 {
		if err := s.state.Apply(e); err != nil {
			return err
		}
	}
	if !s.live {
		if e.Type == event.TypeLive {
			s.goLive(e.Live)
		} else if e.Seq != 0 {
			s.replay = append(s.replay, e)
		}
		return nil
	}
	if err := s.onLiveEvent(e); err != nil {
		return err
	}
	s.refresh()
	return nil
}

func (s *attachment) onLiveEvent(e event.Event) error {
	switch e.Type {
	case event.TypeControl:
		s.controller = e.Control.Client
	case event.TypeStatus:
		s.activity = e.Status.Activity
	case event.TypeLive:
		s.controller, s.activity = e.Live.Controller, e.Live.Status.Activity
	case client.TypeLost:
		s.print("gx: connection to the %s lost; reconnecting...\n", s.target.label())
	case client.TypeRestored:
		s.print("gx: reconnected to the %s\n", s.target.label())
	case event.TypeApproval, event.TypeTurnEnd:
		s.bell()
	case event.TypeClose:
		s.closed, s.done = true, true
	}
	return s.view.Apply(e)
}

// goLive renders the end of the replayed log, then follows live events.
func (s *attachment) goLive(live *event.Live) {
	s.live = true
	s.controller, s.activity = live.Controller, live.Status.Activity
	s.header()
	start := recentTurns(s.replay, shownTurns)
	if start > 0 {
		s.print("\x1b[90m[%d earlier events not shown]\x1b[0m\n", start)
	}
	for _, e := range s.replay[start:] {
		_ = s.view.Apply(e)
	}
	s.replay = nil
	if s.state.Closed {
		s.closed, s.done = true, true
		return
	}
	s.refresh()
	if s.prompt != "" {
		s.send(s.prompt, event.Queue)
	}
}

func (s *attachment) header() {
	where := "local"
	if s.target.name != "" {
		where = s.target.name
	}
	settings := s.state.Settings
	s.print(
		"\x1b[90mgx session %s on %s | %s | %s %s | %s\x1b[0m\n",
		s.id[:12],
		where,
		s.state.Session.Cwd,
		settings.Model,
		settings.Effort,
		settings.Permissions,
	)
}

// recentTurns returns the index of the n-th last turn start in events.
func recentTurns(events []event.Event, n int) int {
	for i := len(events) - 1; i >= 0; i-- {
		if events[i].Type == event.TypeTurnStart {
			if n--; n == 0 {
				return i
			}
		}
	}
	return 0
}

// refresh shows queued input, the approval prompt, and the controller.
func (s *attachment) refresh() {
	var queued []string
	for _, input := range s.state.Queue() {
		queued = append(queued, input.Text)
	}
	for id, text := range s.sending {
		if !s.state.Seen(id) {
			queued = append(queued, text+" (sending)")
		}
	}
	s.editor.SetQueued(queued)
	prompt, notice := "> ", ""
	switch {
	case s.controller != "" && s.controller != s.client:
		notice = "another terminal controls this session; press Enter to take over"
	case s.state.Approval != nil:
		prompt = "approve " + term.Sanitize(s.state.Approval.Effect) + "? [y/N] "
	}
	s.editor.SetNotice(notice)
	s.editor.SetPrompt(prompt)
	s.drawStatus()
}

// drawStatus updates the status row and redraws the live region.
func (s *attachment) drawStatus() {
	status := ""
	switch {
	case s.state.Approval != nil:
		status = "waiting for approval"
	case s.state.Turn != "":
		s.dots = s.dots%3 + 1
		status = or(s.activity, "working") + strings.Repeat(".", s.dots) + "  (Esc to interrupt)"
	}
	s.editor.SetStatus(status)
	s.editor.Draw()
}

func (s *attachment) bell() {
	_, _ = s.out.WriteString("\a")
}

func (s *attachment) onKeys(ctx context.Context, keys []term.Key) error {
	for _, k := range keys {
		if err := s.onKey(ctx, k); err != nil || s.done {
			return err
		}
	}
	return nil
}

func (s *attachment) onKey(ctx context.Context, k term.Key) error {
	switch s.editor.Handle(k) {
	case term.Submit:
		return s.submit(ctx, event.Steer)
	case term.Queue:
		return s.submit(ctx, event.Queue)
	case term.Interrupt:
		s.interrupt(ctx)
	case term.Leave:
		s.done = true
	case term.Suspend:
		s.suspend()
	}
	return nil
}

// submit acts on the draft: it takes control back, answers the approval
// prompt, runs a command, or sends input.
func (s *attachment) submit(ctx context.Context, mode string) error {
	text := strings.TrimSpace(s.editor.Draft())
	if s.controller != "" && s.controller != s.client {
		s.async(func() error { return s.target.client.Claim(ctx, s.id, s.client) })
		return nil
	}
	if s.state.Approval != nil {
		s.editor.SetDraft("")
		s.decide(ctx, text == "y" || text == "yes")
		return nil
	}
	if text == "" {
		return nil
	}
	s.editor.Remember(text)
	s.editor.SetDraft("")
	if strings.HasPrefix(text, "/") {
		return s.command(ctx, text)
	}
	if s.state.Turn == "" {
		mode = event.Queue
	}
	s.send(text, mode)
	return nil
}

func (s *attachment) send(text, mode string) {
	input := event.Input{ID: randomHex(16), Mode: mode, Text: text}
	s.sending[input.ID] = text
	s.refresh()
	go func() {
		err := s.target.client.Submit(context.Background(), s.id, s.client, input)
		s.results <- func() error {
			delete(s.sending, input.ID)
			if err != nil {
				s.print("gx: input not sent: %v\n", err)
				if s.editor.Draft() == "" {
					s.editor.SetDraft(text)
				}
			}
			s.refresh()
			return nil
		}
	}()
}

func (s *attachment) decide(ctx context.Context, approved bool) {
	approval := s.state.Approval.ID
	s.async(func() error {
		return s.target.client.Decide(ctx, s.id, s.client, event.Decision{
			Approval: approval, Approved: approved,
		})
	})
}

// interrupt cancels the approval prompt, or stops the running turn.
func (s *attachment) interrupt(ctx context.Context) {
	switch {
	case s.state.Approval != nil:
		s.decide(ctx, false)
	case s.state.Turn != "":
		turn := s.state.Turn
		s.async(func() error { return s.target.client.Interrupt(ctx, s.id, s.client, turn) })
	}
}

// async runs a request off the terminal goroutine and reports a failure.
func (s *attachment) async(request func() error) {
	go func() {
		err := request()
		s.results <- func() error {
			if err != nil {
				s.print("gx: %v\n", err)
			}
			return nil
		}
	}()
}
