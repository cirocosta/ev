package session

import (
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestDiagramRepairRejectsStaleHost(t *testing.T) {
	h := compactAttemptHost(t)
	r := event.DiagramRepair{
		Target:     event.DiagramTarget("answer"),
		Block:      1,
		Language:   "svg",
		Attempt:    1,
		Status:     "unavailable",
		Diagnostic: "helper missing",
	}
	if err := h.DiagramRepair(r); err != nil {
		t.Fatal(err)
	}
	h.s.mu.Lock()
	err := h.s.endTurnLocked(h.id, llm.Usage{}, nil)
	count := len(h.s.events)
	h.s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	if err := h.DiagramRepair(r); err == nil {
		t.Fatal("stale host accepted")
	}
	h.s.mu.Lock()
	defer h.s.mu.Unlock()
	if len(h.s.events) != count {
		t.Fatal("stale repair journaled")
	}
}

func TestDiagramRepairReferencesPreserveOriginal(t *testing.T) {
	r := event.DiagramRepair{Target: event.DiagramTarget("same"), Status: "corrected"}
	events := []event.Event{
		{Seq: 1, Type: event.TypeTurnStart},
		{Seq: 2, Message: &event.Message{Message: llm.Message{Role: llm.Assistant, Text: "same"}}},
		{Seq: 3, Message: &event.Message{Message: llm.Message{Role: llm.Assistant, Text: "same"}}},
	}
	got := diagramRepairReferences(r, events)
	if got.MessageSeq != 3 {
		t.Fatalf("original = %d", got.MessageSeq)
	}
	events = append(
		events,
		event.Event{Seq: 4, DiagramRepair: &event.DiagramRepair{Target: r.Target, MessageSeq: 3}},
		event.Event{
			Seq:     5,
			Message: &event.Message{Message: llm.Message{Role: llm.Assistant, Text: "same"}},
		},
	)
	got = diagramRepairReferences(r, events)
	if got.MessageSeq != 3 || got.ReplacementSeq != 5 {
		t.Fatalf("references = %+v", got)
	}
}

func TestDiagramRepairReferencesDuplicateAnswers(t *testing.T) {
	target := event.DiagramTarget("same")
	for _, status := range []string{"corrected", "stopped", "requested"} {
		t.Run(status, func(t *testing.T) {
			events := []event.Event{
				{Seq: 1, Type: event.TypeTurnStart},
				{
					Seq: 2,
					Message: &event.Message{
						Message: llm.Message{Role: llm.Assistant, Text: "same"},
					},
				},
				{
					Seq: 3,
					DiagramRepair: &event.DiagramRepair{
						Target:     target,
						MessageSeq: 2,
						Status:     "corrected",
					},
				},
				{
					Seq: 4,
					Message: &event.Message{
						Message: llm.Message{Role: llm.Assistant, Text: "same"},
					},
				},
			}
			r := event.DiagramRepair{Target: target, Status: "requested"}
			got := diagramRepairReferences(r, events[:3])
			if got.MessageSeq != 2 {
				t.Fatalf("next block original = %d, want 2", got.MessageSeq)
			}
			got = diagramRepairReferences(r, events)
			if got.MessageSeq != 4 {
				t.Fatalf("new operation original = %d, want 4", got.MessageSeq)
			}
			events = append(
				events,
				event.Event{
					Seq: 5,
					DiagramRepair: &event.DiagramRepair{
						Target:     target,
						MessageSeq: 4,
						Status:     status,
					},
				},
				event.Event{
					Seq: 6,
					Message: &event.Message{
						Message: llm.Message{Role: llm.Assistant, Text: "same"},
					},
				},
			)
			if status == "requested" {
				r.Status = "corrected"
			}
			got = diagramRepairReferences(r, events)
			want := uint64(4)
			if status == "corrected" {
				want = 6
			}
			if got.MessageSeq != want {
				t.Fatalf("original = %d, want %d", got.MessageSeq, want)
			}
			if status == "requested" && got.ReplacementSeq != 6 {
				t.Fatalf("replacement = %d", got.ReplacementSeq)
			}
		})
	}
}
