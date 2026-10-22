package agent

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"testing"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/visual"
)

type diagramHost struct {
	host
	repairs []event.DiagramRepair
}

func (h *diagramHost) DiagramRepair(r event.DiagramRepair) error {
	h.repairs = append(h.repairs, r)
	if r.Status == "requested" {
		h.messages = append(h.messages, r.Instruction())
	}
	return nil
}

type validatorFunc func(context.Context, string) ([]visual.Block, error)

func (f validatorFunc) Validate(ctx context.Context, text string) ([]visual.Block, error) {
	return f(ctx, text)
}

func TestDiagramValidationCancellation(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	p := &scripted{answers: []func(llm.Request) (llm.Response, error){text("original")}}
	l := loop(p)
	l.Validator = validatorFunc(
		func(context.Context, string) ([]visual.Block, error) { cancel(); return nil, context.Canceled },
	)
	h := &diagramHost{}
	if _, err := l.Run(ctx, h); err != context.Canceled {
		t.Fatalf("error %v", err)
	}
	if len(p.requests) != 1 || len(h.repairs) != 0 {
		t.Fatal("repair launched after cancellation")
	}
}

type invalidVisual struct{}

func (invalidVisual) Validate(_ context.Context, text string) ([]visual.Block, error) {
	return []visual.Block{{Index: 1, Language: "svg", Source: text, Error: "bad svg"}}, nil
}

func TestDiagramRepairBudgetAndNoTools(t *testing.T) {
	p := &scripted{
		answers: []func(llm.Request) (llm.Response, error){
			text("original"),
			text("second"),
			text("third"),
		},
	}
	l := loop(p)
	l.Validator = invalidVisual{}
	h := &diagramHost{}
	if _, err := l.Run(t.Context(), h); err != nil {
		t.Fatal(err)
	}
	if len(p.requests) != 3 {
		t.Fatalf("requests %d", len(p.requests))
	}
	for _, r := range p.requests[1:] {
		if len(r.Tools) != 0 {
			t.Fatal("repair tools exposed")
		}
	}
	if len(h.repairs) != 4 {
		t.Fatalf("repair events %v", h.repairs)
	}
	if len(h.records) != 3 {
		t.Fatal("assistant messages lost")
	}
}

func TestDiagramRepairRejectsTools(t *testing.T) {
	p := &scripted{
		answers: []func(llm.Request) (llm.Response, error){
			text("original"),
			func(llm.Request) (llm.Response, error) {
				return llm.Response{
					Message: llm.Message{
						Role:      llm.Assistant,
						ToolCalls: []llm.ToolCall{{ID: "unexpected", Name: "shell"}},
					},
				}, nil
			},
		},
	}
	l := loop(p)
	l.Validator = invalidVisual{}
	h := &diagramHost{}
	if _, err := l.Run(t.Context(), h); err != nil {
		t.Fatal(err)
	}
	if len(p.requests) != 2 {
		t.Fatalf("requests %d", len(p.requests))
	}
	for _, m := range h.records {
		if len(m.ToolCalls) > 0 {
			t.Fatal("unexpected tool persisted")
		}
	}
}

type interruptDiagramHost struct {
	diagramHost
	pending   bool
	onRequest bool
}

func (h *interruptDiagramHost) PendingSteer() bool { return h.pending }
func (h *interruptDiagramHost) DiagramRepair(r event.DiagramRepair) error {
	err := h.diagramHost.DiagramRepair(r)
	if h.onRequest && r.Status == "requested" {
		h.pending = true
	}
	return err
}

func TestRepairSteeringBoundaries(t *testing.T) {
	for _, duringJournal := range []bool{false, true} {
		t.Run(fmt.Sprint(duringJournal), func(t *testing.T) {
			h := &interruptDiagramHost{onRequest: duringJournal}
			p := &scripted{}
			l := loop(p)
			l.Validator = validatorFunc(func(context.Context, string) ([]visual.Block, error) {
				if !duringJournal {
					h.pending = true
				}
				return []visual.Block{{Index: 1, Language: "svg", Error: "bad"}}, nil
			})
			if err := l.repairDiagrams(t.Context(), h, &turn{}, "original"); err != nil {
				t.Fatal(err)
			}
			if len(p.requests) != 0 {
				t.Fatal("provider called after steering")
			}
			if duringJournal && h.repairs[len(h.repairs)-1].Status == "requested" {
				t.Fatal("repair left pending")
			}
		})
	}
}

func TestCheckRepairCancellationDuringValidation(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	l := loop(&scripted{})
	l.Validator = validatorFunc(func(context.Context, string) ([]visual.Block, error) {
		cancel()
		return []visual.Block{{Index: 1, Language: "svg", Source: "new", Error: "bad"}}, nil
	})
	status, _, next := l.checkRepair(
		ctx,
		&diagramHost{},
		visual.Block{Language: "svg"},
		"replacement",
	)
	if status != "stopped" || next != nil {
		t.Fatalf("%s %v", status, next)
	}
}

func TestRepairRequestFailureClosesPending(t *testing.T) {
	p := &scripted{
		answers: []func(llm.Request) (llm.Response, error){
			func(llm.Request) (llm.Response, error) { return llm.Response{}, errors.New("offline") },
		},
	}
	l := loop(p)
	l.Validator = invalidVisual{}
	h := &diagramHost{}
	_ = l.repairDiagrams(t.Context(), h, &turn{}, "original")
	if len(h.repairs) != 2 || h.repairs[1].Status != "unavailable" {
		t.Fatalf("events %v", h.repairs)
	}
}

func TestRepairOutcomes(t *testing.T) {
	for _, tc := range []struct {
		name   string
		blocks []visual.Block
		want   string
		retry  bool
	}{
		{"success", []visual.Block{{Index: 1, Language: "svg", Source: "fixed"}}, "corrected", false},
		{"missing fence", nil, "stopped", false},
		{"repeated invalid", []visual.Block{{Index: 1, Language: "svg", Source: "old", Error: "bad"}}, "stopped", false},
		{"invalid correction", []visual.Block{{Index: 1, Language: "svg", Source: "new", Error: "still bad"}}, "stopped", true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			l := loop(&scripted{})
			l.Validator = validatorFunc(
				func(context.Context, string) ([]visual.Block, error) { return tc.blocks, nil },
			)
			status, _, next := l.checkRepair(
				t.Context(),
				&diagramHost{},
				visual.Block{Index: 1, Language: "svg", Source: "old"},
				"answer",
			)
			if status != tc.want || (next != nil) != tc.retry {
				t.Fatalf("%s %v", status, next)
			}
		})
	}
}

func TestRepairMultiBlockBudget(t *testing.T) {
	p := &scripted{
		answers: []func(llm.Request) (llm.Response, error){text("fixed one"), text("fixed two")},
	}
	l := loop(p)
	l.Validator = validatorFunc(func(context.Context, string) ([]visual.Block, error) {
		return []visual.Block{{Index: 1, Language: "svg", Source: "fixed"}}, nil
	})
	h := &diagramHost{}
	state := &turn{}
	blocks := []visual.Block{
		{Index: 1, Language: "svg", Error: "bad"},
		{Index: 2, Language: "svg", Error: "bad"},
		{Index: 3, Language: "svg", Error: "bad"},
	}
	if err := l.repairBlocks(t.Context(), h, h, state, "original", blocks); err != nil {
		t.Fatal(err)
	}
	if len(p.requests) != 2 || state.repairs != 2 {
		t.Fatalf("requests %d repairs %d", len(p.requests), state.repairs)
	}
}

func TestRepairToolRejectionPreservesText(t *testing.T) {
	p := &scripted{
		answers: []func(llm.Request) (llm.Response, error){func(llm.Request) (llm.Response, error) {
			return llm.Response{
				Message: llm.Message{
					Role:      llm.Assistant,
					Text:      "explanation",
					ToolCalls: []llm.ToolCall{{ID: "x", Name: "shell"}},
				},
			}, nil
		}},
	}
	l := loop(p)
	h := &diagramHost{}
	answer, err := l.repairRequest(t.Context(), h, &turn{})
	if err != nil || answer != "" {
		t.Fatalf("%q %v", answer, err)
	}
	if len(h.records) != 1 || h.records[0].Text != "explanation" ||
		len(h.records[0].ToolCalls) != 0 {
		t.Fatalf("records %v", h.records)
	}
}

func TestRepairDiagnosticKeepsUTF8AtByteLimit(t *testing.T) {
	diagnostic := repairDiagnostic(strings.Repeat("図", 2000))
	if len(diagnostic) > 4096 || !utf8.ValidString(diagnostic) {
		t.Fatal("truncated diagnostic would be rejected by the event fold")
	}
}

func TestRepairStopsBatchAfterUnfixableBlock(t *testing.T) {
	p := &scripted{answers: []func(llm.Request) (llm.Response, error){text("same invalid diagram")}}
	l := loop(p)
	l.Validator = validatorFunc(func(context.Context, string) ([]visual.Block, error) {
		return []visual.Block{
			{Index: 1, Language: "svg", Source: "same", Error: "still invalid"},
		}, nil
	})
	h := &diagramHost{}
	blocks := []visual.Block{
		{Index: 1, Language: "svg", Source: "same", Error: "invalid"},
		{Index: 2, Language: "svg", Source: "other", Error: "invalid"},
	}
	if err := l.repairBlocks(t.Context(), h, h, &turn{}, "original", blocks); err != nil {
		t.Fatal(err)
	}
	if len(p.requests) != 1 {
		t.Fatal("unfixable diagram should stop automatic repair rather than start another block")
	}
}
