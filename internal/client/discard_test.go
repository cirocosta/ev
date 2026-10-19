package client

import (
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
)

func TestDiscardAPI(t *testing.T) {
	s := start(t)
	id := s.create(t)
	ctx := t.Context()
	for _, input := range []string{"", "invalid", event.NewID()} {
		if err := s.client.Discard(ctx, id, input); !IsCode(err, server.CodeInvalid) {
			t.Fatalf("discard %q = %v", input, err)
		}
	}
	input := event.Input{ID: event.NewID(), Mode: event.Queue, Text: "hello"}
	if err := s.client.Submit(ctx, id, input); err != nil {
		t.Fatal(err)
	}
	collect(
		t,
		s.client,
		FollowOptions{Session: id},
		func(e event.Event) bool { return e.Type == event.TypeTurnEnd },
	)
	for range 2 {
		if err := s.client.Discard(ctx, id, input.ID); err != nil {
			t.Fatalf("delivered input = %v", err)
		}
	}
	other, err := Remote(s.http.URL, token, "b")
	if err != nil {
		t.Fatal(err)
	}
	if err := other.Discard(ctx, id, input.ID); !IsCode(err, server.CodeNotController) {
		t.Fatalf("unauthorized discard = %v", err)
	}
	unauthenticated, err := Remote(s.http.URL, "wrong", "a")
	if err != nil {
		t.Fatal(err)
	}
	if err := unauthenticated.Discard(ctx, id, input.ID); err == nil {
		t.Fatal("accepted invalid token")
	}
}
