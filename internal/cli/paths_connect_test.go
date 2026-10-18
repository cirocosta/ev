package cli

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/client"
)

// TestTheServerGetsTheClientsPaths starts from relative paths, such as
// EV_STATE=. or a/b, and checks that the server a client starts in another
// directory gets the same directories as absolute paths.
func TestTheServerGetsTheClientsPaths(t *testing.T) {
	cwd, err := os.Getwd()
	if err != nil {
		t.Fatal(err)
	}
	dir, err := os.MkdirTemp(cwd, "paths-test-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(dir) })
	for _, relative := range []string{".", filepath.Join(filepath.Base(dir), "state")} {
		p, err := findPaths(func(key string) string {
			switch key {
			case "EV_STATE", "EV_HOME", "CODEX_HOME":
				return relative
			default:
				return ""
			}
		})
		if err != nil {
			t.Fatal(err)
		}
		want, err := filepath.Abs(relative)
		if err != nil {
			t.Fatal(err)
		}
		env := p.serve("ev").Env
		for _, key := range []string{"EV_STATE", "EV_HOME", "CODEX_HOME"} {
			if got := lookup(env, key); got != want {
				t.Errorf("%s=%s: the server gets %q, want %q", key, relative, got, want)
			}
		}
	}
}

// lookup returns the value of key in env, where a later entry wins, as
// it does for exec.
func lookup(env []string, key string) string {
	for i := len(env) - 1; i >= 0; i-- {
		if value, ok := strings.CutPrefix(env[i], key+"="); ok {
			return value
		}
	}
	return ""
}

func TestWaitBoundsStalledStartupProbe(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(_ http.ResponseWriter, r *http.Request) {
		<-r.Context().Done()
	}))
	defer srv.Close()
	c, err := client.Remote(srv.URL, "", "test")
	if err != nil {
		t.Fatal(err)
	}
	const timeout = 200 * time.Millisecond
	start := time.Now()
	err = wait(t.Context(), timeout, func(ctx context.Context) bool {
		_, err := c.Info(ctx)
		return err == nil
	})
	if !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("wait: %v", err)
	}
	// the client's own timeout is 30s; the probe must end with wait's.
	if elapsed := time.Since(start); elapsed > 10*timeout {
		t.Fatalf("startup probe outlived the startup timeout: %s", elapsed)
	}
}
