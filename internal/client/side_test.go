package client

import (
	"reflect"
	"slices"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
)

func TestSideQuestionOverHTTPDoesNotAppendToSource(t *testing.T) {
	s := start(t)
	id := s.create(t)
	if err := s.client.Submit(
		t.Context(),
		id,
		event.Input{ID: event.NewID(), Mode: event.Steer, Text: "main task"},
	); err != nil {
		t.Fatal(err)
	}
	before := collect(
		t,
		s.client,
		FollowOptions{Session: id},
		func(e event.Event) bool { return e.Type == event.TypeTurnEnd },
	)
	answer, err := s.client.SideQuestion(t.Context(), id, "side question")
	if err != nil || !strings.Contains(answer.Text, "side question") {
		t.Fatalf("answer = %+v, %v", answer, err)
	}
	after := collect(
		t,
		s.client,
		FollowOptions{Session: id},
		func(e event.Event) bool { return e.Type == event.TypeLive },
	)
	before = slices.DeleteFunc(before, func(e event.Event) bool { return e.Seq == 0 })
	after = slices.DeleteFunc(after, func(e event.Event) bool { return e.Seq == 0 })
	if !reflect.DeepEqual(before, after) {
		t.Fatal("side question changed source events")
	}
	info, err := s.client.Info(t.Context())
	if err != nil || !slices.Contains(info.Capabilities, "side-questions") {
		t.Fatalf("missing side question capability: %+v %v", info, err)
	}
	if _, err := s.client.SideQuestion(t.Context(), id, ""); !IsCode(err, server.CodeInvalid) {
		t.Fatalf("invalid question: %v", err)
	}
}
