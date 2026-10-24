package cli

import (
	"cmp"
	"context"
	"fmt"
	"strings"
	"unicode"

	"github.com/cirocosta/ev/cli/internal/term"
	"github.com/cirocosta/ev/sdk/go/event"
)

// attachment is the client side of one attached session: the fold of its
// log, the view that renders it, and the input on its way to the server.
// It runs on the terminal goroutine; requests run on their own and report
// back through results.
type attachment struct {
	ui     *ui
	ctx    context.Context
	id     string
	prompt string

	lastMessage uint64
	state       event.State
	view        *term.View
	replay      []event.Event
	live        bool
	controller  string
	activity    string
	dots        int
	// sending holds input posted but not yet in the log, by id.
	sending map[string]string
	replies replies
	results chan func()
	voice   voiceView

	done bool
	next string
}

func newAttachment(ctx context.Context, u *ui, id, prompt string) *attachment {
	return &attachment{
		ui:     u,
		ctx:    ctx,
		id:     id,
		prompt: prompt,
		view: term.NewView(u.editor, term.ViewOptions{
			Color: true, Markdown: term.Markdown(u.editor.Width),
		}),
		sending: make(map[string]string),
		results: make(chan func(), 64),
	}
}

// async runs request off the terminal goroutine and then calls then on it
// with the result, unless the attachment ended meanwhile.
func (s *attachment) async(request func() error, then func(error)) {
	go func() {
		err := request()
		s.post(func() { then(err) })
	}()
}

// post runs f on the terminal goroutine, unless the attachment ended.
func (s *attachment) post(f func()) {
	select {
	case s.results <- f:
	case <-s.ctx.Done():
	}
}

func (s *attachment) report(err error) {
	if err != nil {
		s.ui.print("ev: %v\n", err)
	}
}

// connection reports a lost or restored connection; Follow calls it on its
// own goroutine.
func (s *attachment) connection(up bool) {
	text := "ev: connection to the %s lost; reconnecting...\n"
	if up {
		text = "ev: reconnected to the %s\n"
	}
	s.post(func() { s.ui.print(text, s.ui.target.label()) })
}

func (s *attachment) onEvent(e event.Event) error {
	if err := s.foldEvent(e); err != nil {
		return err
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
	// the view redraws streamed text itself; a refresh per frame would
	// also spin the status dots.
	if e.Type != event.TypeText {
		s.refresh()
	}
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
	case event.TypeApproval, event.TypeQuestion, event.TypeTurnEnd:
		s.bell()
	case event.TypeClose:
		s.ui.closed, s.done = true, true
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
		s.ui.print("\x1b[90m[%d earlier events not shown]\x1b[0m\n", start)
	}
	// voice inputs print nothing, but the view needs them to show the
	// delegations of the shown turns as what was said.
	for _, e := range s.replay[:start] {
		if e.Type == event.TypeInput && e.Input.Voice != nil {
			_ = s.view.Apply(e)
		}
	}
	for _, e := range s.replay[start:] {
		_ = s.view.Apply(e)
	}
	_ = s.view.Apply(event.Event{Type: event.TypeLive, Live: live})
	s.replay = nil
	if s.state.Closed {
		s.ui.closed, s.done = true, true
		return
	}
	s.refresh()
	s.watchVoice()
	if s.prompt != "" {
		s.send(s.prompt, event.Queue)
	}
}

func (s *attachment) header() {
	s.ui.print("\x1b[90m%s\x1b[0m\n", header(s.id, s.ui.target.host(), s.state.Session))
	if planning := s.state.Planning; planning != nil {
		mode := "off"
		if planning.Enabled {
			mode = "on"
		}
		s.ui.print("ev: plan document: %s (Plan mode %s)\n", planning.Path, mode)
	}
}

// header describes a session: where it runs, the parent that started it,
// its directory, and its settings.
func header(id, machine string, info event.Session) string {
	text := fmt.Sprintf("ev session %s on %s | ", event.Short(id), machine)
	if p := info.Parent; p != nil {
		text += "subagent of " + event.Short(p.Session)
		if p.Machine != "" {
			text += " on " + p.Machine
		}
		text += " | "
	}
	if info.Aside != nil {
		text += "tool-free aside | "
	}
	settings := info.Settings
	model := settings.Model
	if settings.Provider != "" {
		model = settings.Provider + " " + model
	}
	return text + fmt.Sprintf("%s | %s %s | %s",
		info.Cwd, model, settings.Effort, settings.Permissions)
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
	editor := s.ui.editor
	editor.SetQueued(queued)
	prompt, notice := "> ", ""
	if s.state.Planning != nil && s.state.Planning.Enabled {
		prompt = "plan> "
	}
	switch {
	case !s.controls():
		notice = "another terminal controls this session; press Enter to take over"
	case s.state.Approval != nil:
		prompt = "approve " + term.Sanitize(s.state.Approval.Effect) + "? [y/N] "
	case s.asking():
		prompt = s.questionPrompt()
	}
	editor.SetNotice(notice)
	editor.SetPrompt(prompt)
	s.drawStatus()
}

// asking reports whether a question waits for replies not yet sent.
func (s *attachment) asking() bool {
	q := s.state.Question
	return q != nil && (s.replies.question != q.ID || len(s.replies.got) < len(q.Questions))
}

func (s *attachment) controls() bool {
	return s.controller == "" || s.controller == s.ui.app.clientID
}

// drawStatus updates the status row and redraws the live region.
func (s *attachment) drawStatus() {
	status := ""
	switch {
	case s.state.Approval != nil:
		status = "waiting for approval"
	case s.state.Question != nil:
		status = "waiting for answers  (Esc to interrupt)"
	case s.state.Turn != "":
		s.dots = s.dots%3 + 1
		status = cmp.Or(
			s.activity,
			"working",
		) + strings.Repeat(
			".",
			s.dots,
		) + "  (Esc to interrupt)"
	}
	if active := s.state.DelegationActive(); active > 0 {
		if status != "" {
			status += " | "
		}
		children := "children"
		if active == 1 {
			children = "child"
		}
		status += fmt.Sprintf("%d background %s", active, children)
		if s.state.Turn == "" && s.state.DelegationWorking() {
			status += "  (Esc to pause continuation)"
		}
	}
	if voice := s.voiceStatusRow(); voice != "" {
		status = strings.TrimSpace(voice + "   " + status)
	}
	s.ui.editor.SetStatus(status)
	s.ui.editor.Draw()
}

func (s *attachment) bell() {
	_, _ = s.ui.out.WriteString("\a")
}

func (s *attachment) onKey(k term.Key) {
	switch s.ui.editor.Handle(k) {
	case term.Submit:
		s.submit(event.Steer)
	case term.Queue:
		s.submit(event.Queue)
	case term.Interrupt:
		s.interrupt()
	case term.Leave:
		s.done = true
	case term.Suspend:
		s.ui.suspend()
	}
}

// submit acts on the draft: it takes control back, answers the approval
// prompt, runs a command, or sends input.
func (s *attachment) submit(mode string) {
	text := strings.TrimSpace(s.ui.editor.Draft())
	command := text
	if end := strings.IndexFunc(text, unicode.IsSpace); end >= 0 {
		command = text[:end]
	}
	switch {
	case !s.controls():
		s.async(func() error { return s.ui.target.client.Claim(s.ctx, s.id) }, s.report)
	case command == "/btw":
		s.ui.editor.Remember(text)
		s.ui.editor.SetDraft("")
		s.command(text)
	case s.state.Approval != nil:
		s.answer(text)
	case s.asking():
		s.reply(text)
	case text == "":
	case strings.HasPrefix(text, "/"):
		s.ui.editor.Remember(text)
		s.ui.editor.SetDraft("")
		s.command(text)
	default:
		s.ui.editor.Remember(text)
		s.ui.editor.SetDraft("")
		if s.state.Turn == "" {
			mode = event.Queue
		}
		s.send(text, mode)
	}
}

// answer decides the waiting approval from the draft. A draft that is not
// an answer stays, so that typing is not lost when an approval appears.
func (s *attachment) answer(text string) {
	switch strings.ToLower(text) {
	case "y", "yes":
		s.decide(true)
	case "", "n", "no":
		s.decide(false)
	default:
		s.ui.print("ev: answer the approval with y or n; your draft is kept\n")
		return
	}
	s.ui.editor.SetDraft("")
}

func (s *attachment) send(text, mode string) {
	input := event.Input{ID: event.NewID(), Mode: mode, Text: text}
	s.sending[input.ID] = text
	s.refresh()
	s.async(func() error {
		return s.ui.target.client.Submit(s.ctx, s.id, input)
	}, func(err error) {
		delete(s.sending, input.ID)
		if err != nil {
			s.ui.print("ev: input not sent: %v\n", err)
			if s.ui.editor.Draft() == "" {
				s.ui.editor.SetDraft(text)
			}
		}
		s.refresh()
	})
}

func (s *attachment) decide(approved bool) {
	decision := event.Decision{Approval: s.state.Approval.ID, Approved: approved}
	s.async(func() error { return s.ui.target.client.Decide(s.ctx, s.id, decision) }, s.report)
}

// interrupt denies approval, stops the turn, or pauses autonomous continuation.
func (s *attachment) interrupt() {
	switch {
	case s.state.Approval != nil:
		s.decide(false)
	case s.state.Turn != "" || s.state.DelegationWorking():
		turn := s.state.Turn
		s.async(func() error { return s.ui.target.client.Interrupt(s.ctx, s.id, turn) }, s.report)
	}
}

func (s *attachment) foldEvent(e event.Event) error {
	if e.Seq == 0 {
		return nil
	}
	if err := s.state.Apply(e); err != nil {
		return err
	}
	if e.Type == event.TypeMessage {
		s.lastMessage = e.Seq
	}
	return nil
}
