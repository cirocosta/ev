package session

import (
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

func TestPeekObservationRecovery(t *testing.T) {
	id := event.NewID()
	events := longLog(id, 1, 4)
	through := events[len(events)-1].Seq
	at := events[len(events)-1].Time
	var base uint64
	for index := range 2 {
		if index > 0 {
			events = append(events, event.Event{
				Seq:  uint64(len(events) + 1),
				Time: at.Add(time.Second),
				Type: event.TypeInput,
				Input: &event.Input{
					ID:   event.NewID(),
					Mode: event.Queue,
					Text: strings.Repeat("x", 9000),
				},
			})
			base, through = through, events[len(events)-1].Seq
		}
		events = append(events, event.Event{
			Seq: uint64(len(events) + 1), Time: at.Add(time.Second), Type: event.TypeObservation,
			Observation: &event.Observation{
				Companion: event.CompanionID(
					id,
				),
				Exchange: event.NewID(),
				Base:     base,
				Through:  through,
				Label: event.Label{
					Title:    "Observed",
					State:    event.LabelDone,
					Briefing: strings.Repeat("b", index+1),
				},
			},
		})
	}
	var want event.State
	for _, e := range events {
		if err := want.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	data := encoded(t, events)
	for _, tc := range []struct {
		name, suffix string
		invalid      bool
	}{
		{name: "complete"},
		{name: "torn", suffix: `{"seq":`},
		{name: "malformed final", suffix: "{broken}\n"},
		{name: "long malformed final", suffix: strings.Repeat("x", 9000) + "\n"},
		{name: "malformed interior", suffix: "{broken}\n{}\n", invalid: true},
		{name: "invalid fold", suffix: "{\"seq\":999,\"type\":\"settings\",\"settings\":{\"effort\":\"high\"}}\n", invalid: true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			path := filepath.Join(t.TempDir(), "log")
			if err := os.WriteFile(path, []byte(data+tc.suffix), 0o600); err != nil {
				t.Fatal(err)
			}
			file, err := os.Open(path)
			if err != nil {
				t.Fatal(err)
			}
			defer func() { _ = file.Close() }()
			got, err := peekObservation(file, true)
			if tc.invalid {
				if err == nil || got != nil {
					t.Fatalf("invalid journal returned label: %+v, %v", got, err)
				}
				return
			}
			if err != nil || !reflect.DeepEqual(got, want.Label) {
				t.Fatalf("peek: %+v, %v; want %+v", got, err, want.Label)
			}
		})
	}
}
