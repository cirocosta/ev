package agent

import (
	"context"
	"time"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/visual"
)

type repairHost interface {
	DiagramRepair(event.DiagramRepair) error
}

func (l *Loop) repairDiagrams(ctx context.Context, h Host, t *turn, text string) error {
	journal, ok := h.(repairHost)
	if !ok || l.Validator == nil || t.repairs >= 2 || t.repairStopped || h.PendingSteer() {
		return nil
	}
	blocks, err := l.Validator.Validate(ctx, text)
	if ctx.Err() != nil {
		return ctx.Err()
	}
	if err != nil {
		return l.validationUnavailable(journal, text, err)
	}
	return l.repairBlocks(ctx, h, journal, t, text, blocks)
}

func (l *Loop) repairBlocks(
	ctx context.Context,
	h Host,
	journal repairHost,
	t *turn,
	text string,
	blocks []visual.Block,
) error {
	for _, b := range blocks {
		if b.Error == "" {
			continue
		}
		if t.repairs >= 2 || t.repairStopped || h.PendingSteer() {
			break
		}
		if err := l.repairBlock(ctx, h, journal, t, text, b); err != nil {
			return err
		}
	}
	return nil
}

func (l *Loop) validationUnavailable(h repairHost, text string, err error) error {
	return h.DiagramRepair(
		event.DiagramRepair{
			Target:     event.DiagramTarget(text),
			Block:      1,
			Language:   visual.Language(text),
			Attempt:    1,
			Status:     "unavailable",
			Diagnostic: repairDiagnostic(err.Error()),
		},
	)
}

func repairDiagnostic(s string) string {
	if len(s) <= 4096 {
		return s
	}
	end := 4096
	for !utf8.RuneStart(s[end]) {
		end--
	}
	return s[:end]
}

func (l *Loop) repairBlock(
	ctx context.Context,
	h Host,
	j repairHost,
	t *turn,
	text string,
	b visual.Block,
) error {
	for t.repairs < 2 {
		if err := ctx.Err(); err != nil {
			return err
		}
		if h.PendingSteer() {
			return nil
		}
		replacement, err := l.repairAttempt(ctx, h, j, t, text, b)
		if err != nil {
			return err
		}
		if replacement == nil {
			return ctx.Err()
		}
		b = *replacement
	}
	return nil
}

func (l *Loop) repairAttempt(
	ctx context.Context,
	h Host,
	j repairHost,
	t *turn,
	text string,
	b visual.Block,
) (*visual.Block, error) {
	t.repairs++
	r := event.DiagramRepair{
		Target:     event.DiagramTarget(text),
		Block:      b.Index,
		Language:   b.Language,
		Attempt:    t.repairs,
		Status:     "requested",
		Diagnostic: repairDiagnostic(b.Error),
		Source:     b.Source,
	}
	if err := j.DiagramRepair(r); err != nil {
		return nil, err
	}
	next, err := l.repairRequest(ctx, h, t)
	if err != nil {
		if ctx.Err() == nil {
			r.Status, r.Diagnostic, r.Source = "unavailable", repairDiagnostic(err.Error()), ""
			if journalErr := j.DiagramRepair(r); journalErr != nil {
				return nil, journalErr
			}
		}
		return nil, err
	}
	status, diagnostic, replacement := l.checkRepair(ctx, h, b, next)
	r.Status, r.Diagnostic, r.Source = status, repairDiagnostic(diagnostic), ""
	if err := j.DiagramRepair(r); err != nil {
		return nil, err
	}
	t.repairStopped = status != "corrected" && replacement == nil
	return replacement, nil
}

func (l *Loop) repairRequest(ctx context.Context, h Host, t *turn) (string, error) {
	request := l.request(h)
	request.Tools = nil
	request.SingleAttempt = true
	if ctx.Err() != nil {
		return "", ctx.Err()
	}
	if h.PendingSteer() {
		return "", nil
	}
	h.Activity("fixing diagram")
	start := time.Now()
	response, err := l.Provider.Complete(ctx, request, h)
	t.usage.Add(response.Usage)
	if err != nil {
		return "", err
	}
	// unexpected calls are never persisted as open calls or executed.
	message := response.Message
	if len(message.ToolCalls) > 0 {
		message.ToolCalls = nil
		// opaque replay may contain the same rejected calls.
		message.Replay = nil
		if message.Text == "" {
			message.Text = "[harness rejected unexpected diagram repair tool calls]"
		}
	}
	if err := h.Record(
		event.Message{Message: message, Call: event.NewModelCall(start, response)},
	); err != nil {
		return "", err
	}
	if len(response.Message.ToolCalls) > 0 {
		return "", nil
	}
	return message.Text, nil
}

func (l *Loop) checkRepair(
	ctx context.Context,
	h Host,
	b visual.Block,
	text string,
) (string, string, *visual.Block) {
	if text == "" {
		return "stopped", "empty repair or unexpected tool calls", nil
	}
	if ctx.Err() != nil {
		return "stopped", "diagram repair canceled", nil
	}
	if h.PendingSteer() {
		return "stopped", "diagram repair interrupted by steering", nil
	}
	blocks, err := l.Validator.Validate(ctx, text)
	if ctx.Err() != nil {
		return "stopped", "diagram repair canceled", nil
	}
	if h.PendingSteer() {
		return "stopped", "diagram repair interrupted by steering", nil
	}
	if err != nil {
		return "unavailable", err.Error(), nil
	}
	if len(blocks) != 1 || blocks[0].Language != b.Language {
		return "stopped", "expected exactly one replacement diagram of the same language", nil
	}
	next := blocks[0]
	next.Index = b.Index
	if next.Error == "" {
		return "corrected", "", nil
	}
	if next.Source == b.Source {
		return "stopped", "diagram repair repeated the same invalid source", nil
	}
	return "stopped", next.Error, &next
}
