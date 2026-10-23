package session

import (
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

func TestEndedErrorBoundary(t *testing.T) {
	for _, tc := range []struct{ name, input, want string }{
		{"short", "failed", "failed"},
		{"boundary", strings.Repeat("界", 300), strings.Repeat("界", 300)},
		{"long", strings.Repeat("界", 301), strings.Repeat("界", 300) + "..."},
		{"invalid", "failed\xff\xfe", "failed\ufffd\ufffd"},
		{"invalid_boundary", strings.Repeat("界", 299) + "\xff\xfe", strings.Repeat("界", 299) + "\ufffd..."},
		{"invalid_suffix", strings.Repeat("界", 300) + "\xff", strings.Repeat("界", 300) + "..."},
	} {
		t.Run(tc.name, func(t *testing.T) {
			at := time.Date(2026, 1, 1, 0, 0, 0, 0, time.UTC)
			got := ended(&event.TurnEnd{ID: "turn", Status: event.Failed, Error: tc.input}, at)
			if got.Error != tc.want || got.Turn != "turn" || got.Status != event.Failed ||
				!got.Time.Equal(at) {
				t.Fatalf("ended = %#v, want error %q", got, tc.want)
			}
		})
	}
}
