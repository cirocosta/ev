package llm

import (
	"context"
	"errors"
	"io"
	"testing"
)

func TestCompactionTransientClassification(t *testing.T) {
	for _, tc := range []struct {
		name string
		err  error
		want bool
	}{
		{"truncated stream", io.ErrUnexpectedEOF, true},
		{"closed transport", io.EOF, true},
		{"timeout", context.DeadlineExceeded, true},
		{"server", &apiError{status: 500}, true},
		{"credentials", &apiError{status: 401}, false},
		{"bad request", &apiError{status: 400}, false},
		{"cancellation", context.Canceled, false},
		{"invalid summary", errors.New("invalid summary"), false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			if got := Transient(tc.err); got != tc.want {
				t.Fatalf("Transient(%v)=%t", tc.err, got)
			}
		})
	}
}
