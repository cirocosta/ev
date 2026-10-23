package cli

import (
	"context"
	"errors"
	"io"
	"testing"
)

func TestListArgumentsRejectedBeforeConnecting(t *testing.T) {
	for _, args := range [][]string{
		{"sessions", "unexpected"},
		{"sessions", "--remote", "missing", "unexpected"},
		{"machines", "unexpected"},
		{"machines", "--", "unexpected"},
		{"projects", "show"},
		{"projects", "show", "one", "two", "--remote", "missing"},
	} {
		t.Run(args[0]+"/"+args[len(args)-1], func(t *testing.T) {
			// a canceled context makes any attempted connection fail, not mask bad syntax.
			ctx, cancel := context.WithCancel(context.Background())
			cancel()
			a := &app{io: IO{Out: io.Discard, Err: io.Discard}, paths: paths{State: t.TempDir()}}
			if err := a.dispatch(ctx, args); !errors.Is(err, errUsage) {
				t.Fatalf("got %v, want usage error before connecting", err)
			}
		})
	}
}
