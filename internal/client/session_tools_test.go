package client

import (
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/tool"
)

func TestSessionQueryHTTPAcceptsOnceWithoutWakeAndDeliversOnHumanInput(t *testing.T) {
	s := start(t)
	id := s.create(t)
	out, err := s.client.QuerySession(
		t.Context(),
		tool.SessionQuery{Action: "describe", Target: event.SessionAddress{Session: id}},
	)
	if err != nil {
		t.Fatal(err)
	}
	mail := event.Mail{
		From: event.SessionAddress{Session: event.NewID(), Machine: "sender"},
		To:   out.Sessions[0].SessionAddress,
		Turn: "t",
		Call: "c",
		Key:  "k",
		Text: "review the evidence",
	}
	mail.ID = mail.ReceiptID()
	mail.Context = mail.ModelText()
	for i := range 2 {
		out, err := s.client.QuerySession(
			t.Context(),
			tool.SessionQuery{Action: "send", Target: mail.To, Mail: &mail},
		)
		if err != nil || out.Receipt == nil || out.Receipt.Status != "accepted" ||
			out.Receipt.Duplicate != (i == 1) {
			t.Fatalf("receipt %+v err %v", out, err)
		}
	}
	infos, err := s.client.List(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	if len(infos) != 1 || infos[0].Status != "idle" || infos[0].Controller != "" {
		t.Fatalf("mail woke or claimed recipient: %+v", infos)
	}
	if err := s.client.Submit(
		t.Context(),
		id,
		event.Input{ID: event.NewID(), Mode: event.Queue, Text: "continue"},
	); err != nil {
		t.Fatal(err)
	}
	events := collect(
		t,
		s.client,
		FollowOptions{Session: id},
		func(e event.Event) bool { return e.Type == event.TypeTurnEnd },
	)
	receipts, deliveries := 0, 0
	for _, e := range events {
		if e.Mail != nil {
			receipts++
		}
		if e.Message != nil && e.Message.Mail == mail.ID {
			deliveries++
			if e.Message.Text != mail.Context {
				t.Fatal("mail lost authenticated harness attribution")
			}
		}
	}
	if receipts != 1 || deliveries != 1 {
		t.Fatalf("receipt=%d delivery=%d", receipts, deliveries)
	}
	read, err := s.client.QuerySession(
		t.Context(),
		tool.SessionQuery{Action: "read", Target: mail.To},
	)
	if err != nil {
		t.Fatal(err)
	}
	found := false
	for _, r := range read.Records {
		if r.Origin == "peer" {
			found = true
			if !strings.Contains(r.Text, "peer data") {
				t.Fatal("public projection lost source")
			}
		}
	}
	if !found {
		t.Fatal("HTTP public read did not expose attributed delivery")
	}
	if _, err := s.client.QuerySession(
		t.Context(),
		tool.SessionQuery{Action: "read", Target: mail.To, Limit: 21},
	); !IsCode(
		err,
		server.CodeInvalid,
	) {
		t.Fatalf("server ignored bounds: %v", err)
	}
}
