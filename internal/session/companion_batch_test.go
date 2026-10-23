package session

import (
	"reflect"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func TestCompanionBatchRejectedCandidateIsolation(t *testing.T) {
	s := &Session{}
	for i := range 40 {
		s.events = append(
			s.events,
			event.Event{
				Seq:   uint64(i + 1),
				Type:  event.TypeInput,
				Input: &event.Input{ID: strings.Repeat("x", i+1), Text: "source"},
			},
		)
	}
	first, err := s.companionBatch()
	if err != nil || len(first.Sources) != 32 || first.Through != 32 {
		t.Fatalf("first batch=%#v, %v", first, err)
	}
	second, err := s.companionBatch()
	if err != nil || !reflect.DeepEqual(first, second) {
		t.Fatalf("batch changed across calls: %v", err)
	}
	first.Sources[0].Content = "changed"
	if first.Sources[0].Content == second.Sources[0].Content {
		t.Fatal("batch results share source storage")
	}
}
