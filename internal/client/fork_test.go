package client

import (
	"reflect"
	"slices"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
)

func TestForkHTTPIndependentContinuation(t *testing.T) {
	s := start(t)
	source := s.create(t)
	if err := s.client.Submit(
		t.Context(),
		source,
		event.Input{ID: event.NewID(), Mode: event.Queue, Text: "before fork"},
	); err != nil {
		t.Fatal(err)
	}
	before := collect(
		t,
		s.client,
		FollowOptions{Session: source},
		func(e event.Event) bool { return e.Type == event.TypeTurnEnd },
	)
	var seq uint64
	for _, e := range before {
		if e.Message != nil && e.Message.Role == llm.Assistant {
			seq = e.Seq
		}
	}
	if seq == 0 {
		t.Fatal("no recorded assistant response")
	}
	info, err := s.client.Info(t.Context())
	if err != nil || !slices.Contains(info.Capabilities, "session-fork") {
		t.Fatalf("capability: %+v %v", info, err)
	}
	request := server.ForkRequest{ID: event.NewID(), Seq: seq}
	fork, err := s.client.Fork(t.Context(), source, request)
	if err != nil {
		t.Fatal(err)
	}
	if fork.ID != request.ID || fork.Status != session.StatusIdle || fork.Parent != nil ||
		fork.Fork == nil ||
		fork.Fork.Session != source ||
		fork.Fork.Seq != seq {
		t.Fatalf("fork: %+v", fork)
	}
	if err := s.client.Submit(
		t.Context(),
		fork.ID,
		event.Input{ID: event.NewID(), Mode: event.Queue, Text: "fork only"},
	); err != nil {
		t.Fatal(err)
	}
	forkEvents := collect(t, s.client, FollowOptions{Session: fork.ID}, func(e event.Event) bool {
		return e.Type == event.TypeMessage && e.Message != nil && e.Message.Role == llm.Assistant &&
			e.Message.Text == "echo: fork only"
	})
	var text []string
	for _, e := range forkEvents {
		if e.Message != nil {
			text = append(text, e.Message.Text)
		}
	}
	if !slices.Equal(
		text,
		[]string{"before fork", "echo: before fork", "fork only", "echo: fork only"},
	) {
		t.Fatalf("fork history: %q", text)
	}
	after := collect(
		t,
		s.client,
		FollowOptions{Session: source},
		func(e event.Event) bool { return e.Type == event.TypeLive },
	)
	persisted := func(e event.Event) bool { return e.Seq == 0 }
	if !reflect.DeepEqual(
		slices.DeleteFunc(before, persisted),
		slices.DeleteFunc(after, persisted),
	) {
		t.Fatal("forking or independent continuation changed the source history")
	}
	retry, err := s.client.Fork(t.Context(), source, request)
	if err != nil || retry.ID != fork.ID {
		t.Fatalf("retry after continuation: %+v %v", retry, err)
	}
	_, err = s.client.Fork(t.Context(), source, server.ForkRequest{ID: fork.ID, Seq: seq - 1})
	if !IsCode(err, server.CodeInvalid) {
		t.Fatalf("conflicting retry: %v", err)
	}
}
