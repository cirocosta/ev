package session

import (
	"fmt"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestReadTailOwnsRetainedLines(t *testing.T) {
	for _, size := range []int{32, 4095, 4096, 4097, 9000} {
		t.Run(fmt.Sprint(size), func(t *testing.T) {
			var events []event.Event
			at := time.Date(2026, 10, 22, 12, 0, 0, 0, time.UTC)
			for index := range 24 {
				events = append(events, event.Event{
					Seq: uint64(index + 1), Time: at, Type: event.TypeMessage,
					Message: &event.Message{Message: llm.Message{
						Role: llm.Assistant, Text: fmt.Sprint(index) + strings.Repeat("x", size),
					}},
				})
			}
			last := events[len(events)-1]
			// observation lines reuse the input buffers without replacing the
			// operational tail. seven bad lines leave one recoverable event.
			for range 20 {
				events = append(events, event.Event{
					Seq:  uint64(len(events) + 1),
					Time: at,
					Type: event.TypeObservation,
					Observation: &event.Observation{
						Label: event.Label{Summary: strings.Repeat("y", size)},
					},
				})
			}
			data := encoded(t, events) + strings.Repeat("{broken}\n", recentLines-1) + "{torn"
			tail, err := readTail(strings.NewReader(data))
			if err != nil || tail.last.Message == nil ||
				tail.last.Message.Text != last.Message.Text ||
				tail.last.Seq != last.Seq ||
				!tail.observation {
				t.Fatalf("tail lost its retained event: %+v, %v", tail, err)
			}
		})
	}
}
