package client

import (
	"reflect"
	"slices"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
)

func TestRecordedAsideHTTP(t *testing.T) {
	s := start(t)
	source := s.create(t)
	if err := s.client.Submit(
		t.Context(),
		source,
		event.Input{ID: event.NewID(), Mode: event.Queue, Text: "source"},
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
		if e.Message != nil {
			seq = e.Seq
		}
	}
	capabilities, err := s.client.Info(t.Context())
	if err != nil || !slices.Contains(capabilities.Capabilities, "recorded-asides") {
		t.Fatalf("capabilities: %+v %v", capabilities, err)
	}
	request := server.AsideRequest{
		ID:    event.NewID(),
		Seq:   seq,
		Input: event.Input{ID: event.NewID(), Mode: event.Queue, Text: "aside question"},
	}
	info, err := s.client.Aside(t.Context(), source, request)
	if err != nil {
		t.Fatal(err)
	}
	if info.Aside == nil || info.Fork == nil || info.Cwd != "" || info.Discovery != nil ||
		info.Parent != nil ||
		info.Workspace != nil {
		t.Fatalf("aside info: %+v", info)
	}
	collect(
		t,
		s.client,
		FollowOptions{Session: info.ID},
		func(e event.Event) bool { return e.Message != nil && e.Message.Text == "echo: aside question" },
	)
	if _, err := s.client.Aside(t.Context(), source, request); err != nil {
		t.Fatal(err)
	}
	altered := request
	altered.Input.Text = "conflicting"
	if _, err := s.client.Aside(t.Context(), source, altered); err == nil {
		t.Fatal("conflicting retry accepted")
	}
	if err := s.client.Submit(
		t.Context(),
		info.ID,
		event.Input{ID: event.NewID(), Mode: event.Queue, Text: "second"},
	); err != nil {
		t.Fatal(err)
	}
	collect(
		t,
		s.client,
		FollowOptions{Session: info.ID},
		func(e event.Event) bool { return e.Message != nil && e.Message.Text == "echo: second" },
	)
	if _, err := s.client.CloseAside(t.Context(), info.ID); err != nil {
		t.Fatal(err)
	}
	collect(
		t,
		s.client,
		FollowOptions{Session: info.ID},
		func(e event.Event) bool { return e.Archive != nil && e.Archive.Complete },
	)
	closed, err := s.client.CloseAside(t.Context(), info.ID)
	if err != nil || closed.Archive == nil || !closed.AsideClosing {
		t.Fatalf("close retry: %+v %v", closed, err)
	}
	after := collect(
		t,
		s.client,
		FollowOptions{Session: source},
		func(e event.Event) bool { return e.Type == event.TypeTurnEnd },
	)
	before = slices.DeleteFunc(before, func(e event.Event) bool { return e.Seq == 0 })
	after = slices.DeleteFunc(after, func(e event.Event) bool { return e.Seq == 0 })
	if !reflect.DeepEqual(before, after) {
		t.Fatal("aside changed source")
	}
}
