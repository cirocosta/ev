package event

import (
	"testing"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

func TestDiagramRepairForkReplay(t *testing.T) {
	r := DiagramRepair{
		Turn:       "turn",
		Target:     DiagramTarget("original"),
		Block:      1,
		Language:   "svg",
		Attempt:    1,
		Status:     "requested",
		Diagnostic: "invalid",
		Source:     "source",
	}
	events := []Event{
		{
			Seq:     1,
			Type:    TypeSession,
			Session: &Session{ID: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", Cwd: "/tmp"},
		},
		{Seq: 2, Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}},
		{
			Seq:     3,
			Type:    TypeMessage,
			Message: &Message{Message: llm.Message{Role: llm.Assistant, Text: "original"}},
		},
		{Seq: 4, Type: TypeDiagramRepair, DiagramRepair: &r},
		{
			Seq:     5,
			Type:    TypeMessage,
			Message: &Message{Message: llm.Message{Role: llm.Assistant, Text: "replacement"}},
		},
	}
	fork, err := ForkEvents(events, "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", 5)
	if err != nil {
		t.Fatal(err)
	}
	var s State
	for _, e := range fork {
		if err := s.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	if len(s.Messages) != 3 || s.Messages[1].Text == r.Instruction().Text {
		t.Fatal("fork retained actionable repair instruction")
	}
	if s.Turn != "" {
		t.Fatal("fork retained active turn")
	}
}

func TestDiagramRepairFoldTransitions(t *testing.T) {
	s := State{
		Turn:     "turn",
		Messages: []Message{{Message: llm.Message{Role: llm.Assistant, Text: "original"}}},
	}
	r := DiagramRepair{
		Turn:       "turn",
		Target:     DiagramTarget("original"),
		Block:      1,
		Language:   "svg",
		Attempt:    1,
		Status:     "requested",
		Diagnostic: "invalid",
		Source:     "source",
	}
	apply := func() error { return s.applyDiagramRepair(Event{DiagramRepair: &r}) }
	if err := apply(); err != nil {
		t.Fatal(err)
	}
	if len(s.Messages) != 2 || s.Messages[1].Text != r.Instruction().Text {
		t.Fatal("instruction not folded")
	}
	if err := apply(); err == nil {
		t.Fatal("duplicate requested accepted")
	}
	if err := s.applyMessage(
		Event{
			Seq:     1,
			Message: &Message{Message: llm.Message{Role: llm.Assistant, Text: "replacement"}},
		},
	); err != nil {
		t.Fatal(err)
	}
	r.Status = "corrected"
	if err := apply(); err != nil {
		t.Fatal(err)
	}
	if len(s.Messages) != 3 {
		t.Fatal("terminal outcome added instruction")
	}
	if err := apply(); err == nil {
		t.Fatal("duplicate terminal accepted")
	}
	r.Status = "requested"
	r.Attempt = 2
	r.Turn = "stale"
	if err := apply(); err == nil {
		t.Fatal("stale turn accepted")
	}
}

func TestDiagramRepairTurnEndClosesProjection(t *testing.T) {
	s := State{
		Turn:     "turn",
		Messages: []Message{{Message: llm.Message{Role: llm.Assistant, Text: "original"}}},
	}
	r := DiagramRepair{
		Turn:     "turn",
		Target:   DiagramTarget("original"),
		Block:    1,
		Language: "svg",
		Attempt:  1,
		Status:   "requested",
	}
	if err := s.applyDiagramRepair(Event{DiagramRepair: &r}); err != nil {
		t.Fatal(err)
	}
	if err := s.applyTurnEnd(
		Event{TurnEnd: &TurnEnd{ID: "turn", Status: Interrupted}},
	); err != nil {
		t.Fatal(err)
	}
	if len(s.Messages) != 2 || s.Messages[1].Text == r.Instruction().Text {
		t.Fatal("ended turn retains actionable instruction")
	}
}

func TestDiagramRepairReferencesRejectBeforeMutation(t *testing.T) {
	s := State{Turn: "turn"}
	if err := s.applyMessage(
		Event{
			Seq:     3,
			Message: &Message{Message: llm.Message{Role: llm.Assistant, Text: "original"}},
		},
	); err != nil {
		t.Fatal(err)
	}
	r := DiagramRepair{
		Turn:       "turn",
		Target:     DiagramTarget("original"),
		MessageSeq: 3,
		Block:      1,
		Language:   "svg",
		Attempt:    1,
		Status:     "requested",
	}
	s.LastSeq = 3
	if err := s.applyDiagramRepair(Event{DiagramRepair: &r}); err != nil {
		t.Fatal(err)
	}
	text := s.Messages[1].Text
	r.Status = "corrected"
	r.ReplacementSeq = 3
	if err := s.applyDiagramRepair(Event{DiagramRepair: &r}); err == nil {
		t.Fatal("success without replacement accepted")
	}
	if s.Messages[1].Text != text || s.diagramPending == nil {
		t.Fatal("rejected outcome mutated projection")
	}
	if err := s.applyMessage(
		Event{
			Seq:     5,
			Message: &Message{Message: llm.Message{Role: llm.Assistant, Text: "replacement"}},
		},
	); err != nil {
		t.Fatal(err)
	}
	r.ReplacementSeq = 5
	if err := s.applyDiagramRepair(Event{DiagramRepair: &r}); err != nil {
		t.Fatal(err)
	}
	if s.Messages[1].Text == text || len(s.Messages) != 3 || s.Messages[0].Text != "original" {
		t.Fatal("terminal projection incorrect")
	}
	s.Compact = Compact{Start: 1}
	if s.Conversation()[0].Text != s.Messages[1].Text {
		t.Fatal("compaction boundary shifted")
	}
}

func TestDiagramRepairForkRemapsReferences(t *testing.T) {
	r := DiagramRepair{
		Turn:       "turn",
		Target:     DiagramTarget("original"),
		MessageSeq: 4,
		Block:      1,
		Language:   "svg",
		Attempt:    1,
		Status:     "requested",
	}
	outcome := r
	outcome.Status = "corrected"
	outcome.ReplacementSeq = 6
	events := []Event{
		{
			Seq:     1,
			Type:    TypeSession,
			Session: &Session{ID: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", Cwd: "/tmp"},
		},
		{Seq: 2, Type: TypeClose},
		{Seq: 3, Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}},
		{
			Seq:     4,
			Type:    TypeMessage,
			Message: &Message{Message: llm.Message{Role: llm.Assistant, Text: "original"}},
		},
		{Seq: 5, Type: TypeDiagramRepair, DiagramRepair: &r},
		{
			Seq:     6,
			Type:    TypeMessage,
			Message: &Message{Message: llm.Message{Role: llm.Assistant, Text: "replacement"}},
		},
		{Seq: 7, Type: TypeDiagramRepair, DiagramRepair: &outcome},
		{
			Seq:     8,
			Type:    TypeMessage,
			Message: &Message{Message: llm.Message{Role: llm.Assistant, Text: "done"}},
		},
	}
	fork, err := ForkEvents(events, "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", 8)
	if err != nil {
		t.Fatal(err)
	}
	for _, e := range fork {
		if p := e.DiagramRepair; p != nil {
			if p.MessageSeq != 3 {
				t.Fatal("original reference not remapped")
			}
			if p.Status == "corrected" && p.ReplacementSeq != 5 {
				t.Fatal("replacement reference not remapped")
			}
		}
	}
}

func TestDiagramRepairSequentialBlocks(t *testing.T) {
	for _, status := range []string{"corrected", "stopped"} {
		t.Run(status, func(t *testing.T) {
			var s State
			apply := func(e Event) error { e.Seq = s.LastSeq + 1; return s.Apply(e) }
			for _, e := range []Event{
				{Type: TypeSession, Session: &Session{ID: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", Cwd: "/tmp"}},
				{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}},
				{Type: TypeMessage, Message: &Message{Message: llm.Message{Role: llm.Assistant, Text: "two invalid blocks"}}},
			} {
				if err := apply(e); err != nil {
					t.Fatal(err)
				}
			}
			r := DiagramRepair{
				Turn:       "turn",
				Target:     DiagramTarget("two invalid blocks"),
				MessageSeq: 3,
				Block:      1,
				Language:   "svg",
				Attempt:    1,
				Status:     "requested",
			}
			if err := apply(Event{Type: TypeDiagramRepair, DiagramRepair: &r}); err != nil {
				t.Fatal(err)
			}
			if err := apply(
				Event{
					Type: TypeMessage,
					Message: &Message{
						Message: llm.Message{Role: llm.Assistant, Text: "replacement block one"},
					},
				},
			); err != nil {
				t.Fatal(err)
			}
			r.Status = status
			if status == "corrected" {
				r.ReplacementSeq = 5
			}
			if err := apply(Event{Type: TypeDiagramRepair, DiagramRepair: &r}); err != nil {
				t.Fatal(err)
			}
			r.Status, r.Attempt, r.Block, r.ReplacementSeq = "requested", 2, 2, 0
			err := apply(Event{Type: TypeDiagramRepair, DiagramRepair: &r})
			if status == "corrected" {
				if err != nil {
					t.Fatalf("second block: %v", err)
				}
			} else {
				if err == nil {
					t.Fatal("retry changed block")
				}
				r.Block = 1
				r.MessageSeq = 5
				if err := apply(Event{Type: TypeDiagramRepair, DiagramRepair: &r}); err == nil {
					t.Fatal("retry changed original")
				}
				r.MessageSeq = 3
				if err := apply(Event{Type: TypeDiagramRepair, DiagramRepair: &r}); err != nil {
					t.Fatalf("retry original: %v", err)
				}
			}
		})
	}
}
