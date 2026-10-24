package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/cli/internal/term"
	client "github.com/cirocosta/ev/sdk/go"
	"github.com/cirocosta/ev/sdk/go/event"
	llm "github.com/cirocosta/ev/sdk/go/message"
)

func TestAskWaitsForDelegationContinuationAndIdleApproval(t *testing.T) {
	child := event.ChildID(parentID, "call")
	d := event.DelegationState{
		Child:   child,
		Machine: "xps",
		Status:  event.Done,
		Text:    "child result",
	}
	events := []event.Event{
		{Type: event.TypeSession, Session: &event.Session{ID: parentID}},
		{Type: event.TypeLive, Live: &event.Live{}},
		{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "first"}},
		{
			Type: event.TypeDelegation,
			Delegation: &event.Delegation{
				Action:      "start",
				Child:       child,
				Call:        "call",
				Machine:     "xps",
				Task:        "work",
				Permissions: event.Ask,
				Status:      "starting",
			},
		},
		{Type: event.TypeMessage, Message: &event.Message{Role: llm.Assistant, Text: "launched"}},
		{Type: event.TypeTurnEnd, TurnEnd: &event.TurnEnd{ID: "first", Status: event.Done}},
		{
			Type:     event.TypeApproval,
			Approval: &event.Approval{ID: "approval", Delegation: child, Effect: "child edit"},
		},
		{Type: event.TypeDecision, Decision: &event.Decision{Approval: "approval"}},
		{
			Type: event.TypeDelegation,
			Delegation: &event.Delegation{
				Action: "update",
				Child:  child,
				Status: event.Done,
				Text:   d.Text,
			},
		},
		{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "continuation"}},
		{
			Type: event.TypeMessage,
			Message: &event.Message{
				Role:       llm.User,
				Text:       event.DelegationText(d),
				Delegation: child,
			},
		},
		{
			Type:    event.TypeMessage,
			Message: &event.Message{Role: llm.Assistant, Text: "final answer"},
		},
		{Type: event.TypeTurnEnd, TurnEnd: &event.TurnEnd{ID: "continuation", Status: event.Done}},
	}
	decisions := make(chan event.Decision, 1)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodGet {
			if strings.HasSuffix(r.URL.Path, "/decide") {
				var decision event.Decision
				if err := json.NewDecoder(r.Body).Decode(&decision); err != nil {
					t.Error(err)
				}
				decisions <- decision
			}
			w.WriteHeader(http.StatusOK)
			return
		}
		var seq uint64
		for _, e := range events {
			if e.Type != event.TypeLive {
				seq++
				e.Seq = seq
			}
			if err := json.NewEncoder(w).Encode(e); err != nil {
				return
			}
			w.(http.Flusher).Flush()
		}
		<-r.Context().Done()
	}))
	defer server.Close()
	c, err := client.Remote(server.URL, "", "test")
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
	defer cancel()
	var stdout, stderr bytes.Buffer
	a := &app{io: IO{Out: &stdout, Err: &stderr}}
	if err := a.runAsk(ctx, c, parentID, "delegate"); err != nil {
		t.Fatal(err)
	}
	if got := stdout.String(); got != "launched\nfinal answer\n" {
		t.Fatalf("stdout = %q; ask must wait for continuation", got)
	}
	select {
	case decision := <-decisions:
		if decision.Approved || decision.Approval != "approval" {
			t.Fatalf("decision = %+v", decision)
		}
	default:
		t.Fatal("idle child approval was not denied")
	}
	if !strings.Contains(stderr.String(), "subagent") {
		t.Fatalf("missing lifecycle: %q", stderr.String())
	}
}

func TestAttachmentIdleEscPausesDelegation(t *testing.T) {
	requests := make(chan string, 1)
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var request struct {
			Turn string `json:"turn"`
		}
		if err := json.NewDecoder(r.Body).Decode(&request); err != nil {
			t.Error(err)
		}
		requests <- request.Turn
		w.WriteHeader(http.StatusOK)
	}))
	defer server.Close()
	c, err := client.Remote(server.URL, "", "test")
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	var out bytes.Buffer
	u := &ui{app: &app{}, editor: term.NewEditor(&out, 120, 24), target: target{client: c}}
	s := newAttachment(ctx, u, parentID, "")
	s.state.Delegations = []event.DelegationState{{Child: "child", Status: "unreachable"}}
	s.drawStatus()
	if !strings.Contains(out.String(), "1 background child") {
		t.Errorf("missing background status: %q", out.String())
	}
	s.onKey(term.Key{Kind: term.KeyEsc})
	select {
	case turn := <-requests:
		if turn != "" {
			t.Fatalf("interrupt turn = %q; want idle interrupt", turn)
		}
	case <-ctx.Done():
		t.Fatal("Esc did not send idle interrupt")
	}
}
