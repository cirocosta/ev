package cli

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/client"
)

func TestFindPathsRelativeEnvironment(t *testing.T) {
	cwd, err := os.Getwd()
	if err != nil {
		t.Fatal(err)
	}
	dir, err := os.MkdirTemp(cwd, "paths-test-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(dir) })
	relative := filepath.Base(dir)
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
	for name, got := range map[string]string{"EV_STATE": p.State, "EV_HOME": p.ConfigDir, "CODEX_HOME": p.CodexHome} {
		if got != dir {
			t.Errorf("%s = %q, want %q", name, got, dir)
		}
	}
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
	ctx, cancel := context.WithTimeout(context.Background(), serverTimeout+2*time.Second)
	defer cancel()
	start := time.Now()
	err = wait(ctx, func(ctx context.Context) bool { _, err := c.Info(ctx); return err == nil })
	if !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("wait: %v", err)
	}
	if elapsed := time.Since(start); elapsed > serverTimeout+time.Second {
		t.Fatalf("startup probe exceeded startup timeout: %s", elapsed)
	}
}
