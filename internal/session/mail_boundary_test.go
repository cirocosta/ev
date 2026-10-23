package session

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestPeerMailWaitsForStartedToolWorkToSettle(t *testing.T) {
	release := filepath.Join(t.TempDir(), "release")
	defer func() { _ = os.WriteFile(release, nil, 0o600) }()
	command := fmt.Sprintf("while [ ! -f %q ]; do sleep 0.01; done; printf settled", release)
	args, _ := json.Marshal(map[string]any{"action": "run", "command": command})
	h := newHarness(t, call("shell", string(args)), say("update considered"))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "human", event.Queue, "run the check")
	deadline := time.Now().Add(5 * time.Second)
	for len(s.shells.List()) == 0 {
		if time.Now().After(deadline) {
			t.Fatal("shell did not start")
		}
		time.Sleep(time.Millisecond)
	}
	mail := event.Mail{
		From: event.SessionAddress{Machine: s.deps.machine(), Session: event.NewID()},
		To:   event.SessionAddress{Machine: s.deps.machine(), Session: s.Info().ID},
		Key:  "while-tool-runs",
		Turn: "sender",
		Call: "send",
		Text: "updated contract",
	}
	mail.ID = mail.ReceiptID()
	mail.Context = mail.ModelText()
	if _, err := h.manager.receiveMail(mail); err != nil {
		t.Fatal(err)
	}
	if s.snapshot().Inbox[0].Delivered {
		t.Fatal("peer mail interrupted started tool work")
	}
	if err := os.WriteFile(release, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	await(t, sub, event.TypeTurnEnd)
	var toolSeq, mailSeq uint64
	for _, e := range s.events {
		if e.Message == nil {
			continue
		}
		if e.Message.ToolCallID == "c-shell" {
			toolSeq = e.Seq
			if !strings.Contains(e.Message.Text, "settled") || e.Message.Failed {
				t.Fatal("started command did not finish normally")
			}
		}
		if e.Message.Mail == mail.ID {
			mailSeq = e.Seq
		}
	}
	if toolSeq == 0 || mailSeq <= toolSeq || countType(s, event.TypeTurnStart) != 1 {
		t.Fatalf("wrong boundary: tool=%d mail=%d", toolSeq, mailSeq)
	}
}

func TestActivePeerMailExtendsExistingTurnAtSafeBoundary(t *testing.T) {
	started, release := make(chan struct{}), make(chan struct{})
	h := newHarness(t, hold("working", started, release), say("update considered"))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "human", event.Queue, "work on the original task")
	<-started
	mail := event.Mail{
		From: event.SessionAddress{Machine: s.deps.machine(), Session: event.NewID()},
		To:   event.SessionAddress{Machine: s.deps.machine(), Session: s.Info().ID},
		Key:  "active-update",
		Turn: "sender-turn",
		Call: "sender-call",
		Text: "The API contract is now v2.",
	}
	mail.ID, mail.Context = mail.ReceiptID(), ""
	mail.Context = mail.ModelText()
	if _, err := h.manager.receiveMail(mail); err != nil {
		t.Fatal(err)
	}
	if s.snapshot().Inbox[0].Delivered {
		t.Fatal("mail interrupted the in-flight model call")
	}
	close(release)
	await(t, sub, event.TypeTurnEnd)
	if !s.snapshot().Inbox[0].Delivered {
		t.Fatal("active session ended without receiving its peer update")
	}
	if countType(s, event.TypeTurnStart) != 1 {
		t.Fatal("peer mail started a new turn")
	}
	h.model.mu.Lock()
	defer h.model.mu.Unlock()
	if len(h.model.requests) != 2 {
		t.Fatalf("expected one same-turn continuation, got %d requests", len(h.model.requests))
	}
	messages := h.model.requests[1].Messages
	last := messages[len(messages)-1]
	if last.Role != llm.User || !strings.Contains(last.Text, "[ev peer message") ||
		!strings.Contains(last.Text, mail.Text) {
		t.Fatalf("peer provenance missing: %+v", last)
	}
}
