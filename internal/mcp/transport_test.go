package mcp

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	sdk "github.com/modelcontextprotocol/go-sdk/mcp"
)

func interceptedRuntime(
	t *testing.T,
	call http.HandlerFunc,
	observed ...func(*http.Request),
) (*Manager, string) {
	t.Helper()
	server := fixtureServer(&atomic.Int32{})
	handler := sdk.NewStreamableHTTPHandler(func(*http.Request) *sdk.Server { return server }, nil)
	httpServer := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		for _, observe := range observed {
			observe(r)
		}
		if r.Method == http.MethodPost {
			data, err := io.ReadAll(r.Body)
			if err != nil {
				t.Error(err)
				return
			}
			_ = r.Body.Close()
			r.Body = io.NopCloser(bytes.NewReader(data))
			var message struct {
				Method string `json:"method"`
			}
			_ = json.Unmarshal(data, &message)
			if message.Method == "tools/call" {
				call(w, r)
				return
			}
		}
		handler.ServeHTTP(w, r)
	}))
	t.Cleanup(httpServer.Close)
	c := Config{ProfileDir: t.TempDir(), Workspace: t.TempDir()}
	if err := c.Save(
		context.Background(),
		"fixture",
		Server{Transport: "http", URL: httpServer.URL},
	); err != nil {
		t.Fatal(err)
	}
	m, err := Open(context.Background(), c, nil, os.Getenv)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = m.Close() })
	spec, err := m.Select(context.Background(), "fixture", "echo")
	if err != nil {
		t.Fatal(err)
	}
	m.Definitions()
	return m, spec.Name
}

func TestRuntimeHTTPNoReplay(t *testing.T) {
	for _, mode := range []string{"drop", "unauthorized", "forbidden", "redirect"} {
		t.Run(mode, func(t *testing.T) {
			var effects atomic.Int32
			m, name := interceptedRuntime(t, func(w http.ResponseWriter, _ *http.Request) {
				effects.Add(1)
				switch mode {
				case "drop":
					conn, _, err := w.(http.Hijacker).Hijack()
					if err != nil {
						t.Error(err)
						return
					}
					_ = conn.Close()
				case "unauthorized":
					w.WriteHeader(http.StatusUnauthorized)
					_, _ = io.WriteString(w, "private-server-secret")
				case "forbidden":
					w.WriteHeader(http.StatusForbidden)
					_, _ = io.WriteString(w, "private-server-secret")
				case "redirect":
					w.Header().Set("Location", "http://127.0.0.1:1/forbidden")
					w.WriteHeader(http.StatusTemporaryRedirect)
				}
			})
			ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
			defer cancel()
			_, _, err := m.Call(ctx, name, json.RawMessage(`{}`))
			if err == nil {
				t.Fatal("expected ambiguous failure")
			}
			if strings.Contains(err.Error(), "private-server-secret") {
				t.Fatal("raw server error leaked")
			}
			if effects.Load() != 1 {
				t.Fatalf("replayed effect: %d", effects.Load())
			}
		})
	}
}

func TestRuntimeHTTPCallCancellation(t *testing.T) {
	started := make(chan struct{})
	release := make(chan struct{})
	var effects atomic.Int32
	m, name := interceptedRuntime(
		t,
		func(http.ResponseWriter, *http.Request) { effects.Add(1); close(started); <-release },
	)
	defer close(release)
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan error, 1)
	go func() { _, _, err := m.Call(ctx, name, json.RawMessage(`{}`)); done <- err }()
	<-started
	cancel()
	select {
	case err := <-done:
		if !errors.Is(err, context.Canceled) {
			t.Fatalf("cancellation: %v", err)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("call did not cancel")
	}
	if effects.Load() != 1 {
		t.Fatalf("effects %d", effects.Load())
	}
}

func TestRuntimeProjectRevocation(t *testing.T) {
	m, c, _, calls := runtimeFixture(t)
	ctx := context.Background()
	entries, err := c.List(ctx)
	if err != nil {
		t.Fatal(err)
	}
	server := entries[0].Server
	if err = c.Remove(ctx, "fixture"); err != nil {
		t.Fatal(err)
	}
	data, err := json.Marshal(map[string]any{"servers": map[string]Server{"fixture": server}})
	if err != nil {
		t.Fatal(err)
	}
	if err = os.WriteFile(filepath.Join(c.Workspace, ".mcp.json"), data, 0o644); err != nil {
		t.Fatal(err)
	}
	entries, err = c.List(ctx)
	if err != nil {
		t.Fatal(err)
	}
	if err = c.Trust(ctx, "fixture", entries[0].Fingerprint, "approve"); err != nil {
		t.Fatal(err)
	}
	_ = m.Close()
	m, err = Open(ctx, c, nil, os.Getenv)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Close() }()
	spec, err := m.Select(ctx, "fixture", "echo")
	if err != nil {
		t.Fatal(err)
	}
	m.Definitions()
	if err = c.Trust(ctx, "fixture", entries[0].Fingerprint, "reject"); err != nil {
		t.Fatal(err)
	}
	if _, _, err = m.Call(ctx, spec.Name, json.RawMessage(`{}`)); err == nil {
		t.Fatal("revoked call accepted")
	}
	if calls.Load() != 0 {
		t.Fatal("revoked effect executed")
	}
}

func TestRuntimeHTTPMessageLimit(t *testing.T) {
	m, name := interceptedRuntime(t, func(w http.ResponseWriter, _ *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		_, _ = io.WriteString(w, strings.Repeat(" ", maxMessage+1024))
	})
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
	defer cancel()
	if _, _, err := m.Call(ctx, name, json.RawMessage(`{}`)); err == nil {
		t.Fatal("oversized response accepted")
	}
}

func TestRuntimeUnsupportedContent(t *testing.T) {
	text, failed, err := projectResult(
		&sdk.CallToolResult{
			IsError: true,
			Content: []sdk.Content{
				&sdk.ImageContent{MIMEType: "image/png", Data: []byte("binary")},
			},
		},
	)
	if err != nil || !failed || !strings.Contains(text, "unsupported MCP content") {
		t.Fatalf("projection: %q %v %v", text, failed, err)
	}
}

func TestRuntimeHTTPDoesNotResumeProgressedSSE(t *testing.T) {
	var effects, resumes atomic.Int32
	m, name := interceptedRuntime(t, func(w http.ResponseWriter, _ *http.Request) {
		effects.Add(1)
		w.Header().Set("Content-Type", "text/event-stream")
		_, _ = io.WriteString(
			w,
			"id: progressed\ndata: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/tools/list_changed\"}\n\n",
		)
		w.(http.Flusher).Flush()
	}, func(r *http.Request) {
		if r.Header.Get("Last-Event-ID") != "" {
			resumes.Add(1)
		}
	})
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
	defer cancel()
	if _, _, err := m.Call(ctx, name, json.RawMessage(`{}`)); err == nil {
		t.Fatal("lost SSE response accepted")
	}
	if effects.Load() != 1 || resumes.Load() != 0 {
		t.Fatalf("effects %d resumptions %d", effects.Load(), resumes.Load())
	}
}

func TestRuntimeStdioEffectivePATH(t *testing.T) {
	for _, source := range []string{"session", "definition", "relative", "conflicting-daemon"} {
		t.Run(source, func(t *testing.T) {
			c := Config{ProfileDir: t.TempDir(), Workspace: t.TempDir()}
			bin := filepath.Join(c.Workspace, "bin")
			if err := os.Mkdir(bin, 0o700); err != nil {
				t.Fatal(err)
			}
			exe, err := os.Executable()
			if err != nil {
				t.Fatal(err)
			}
			name := "ev-mcp-effective-path-fixture"
			if source == "conflicting-daemon" {
				name = "sh"
				if _, err := exec.LookPath(name); err != nil {
					t.Fatal("conflict fixture requires sh on daemon PATH: ", err)
				}
			}
			if err := os.Symlink(exe, filepath.Join(bin, name)); err != nil {
				t.Fatal(err)
			}
			env := []string{"PATH=" + bin}
			overrides := map[string]string{"EV_MCP_HELPER": "1"}
			if source != "session" {
				env = []string{"PATH=/nonexistent/daemon-path"}
				overrides["PATH"] = bin
			}
			if source == "relative" {
				overrides["PATH"] = "bin"
			}
			if err := c.Save(context.Background(), "helper", Server{
				Transport: "stdio", Command: name,
				Args: []string{"-test.run=^TestRuntimeHelperProcess$"}, Env: overrides,
			}); err != nil {
				t.Fatal(err)
			}
			m, err := Open(context.Background(), c, env, os.Getenv)
			if err != nil {
				t.Fatal(err)
			}
			defer func() { _ = m.Close() }()
			if _, err := m.Select(context.Background(), "helper", "echo"); err != nil {
				t.Fatal(err)
			}
		})
	}
}

func TestResolveCommandPolicy(t *testing.T) {
	dir := t.TempDir()
	name := "ev-mcp-path-policy-fixture"
	if err := os.WriteFile(
		filepath.Join(dir, name),
		[]byte("#!/bin/sh\nexit 0\n"),
		0o700,
	); err != nil {
		t.Fatal(err)
	}
	for _, path := range []string{"", ".", ":.", "missing", "bin/.."} {
		t.Run("reject_"+path, func(t *testing.T) {
			if _, err := resolveCommand(
				name,
				dir,
				[]string{"PATH=" + path},
			); !errors.Is(
				err,
				exec.ErrNotFound,
			) {
				t.Fatalf("lookup: %v", err)
			}
		})
	}
	for _, command := range []string{"./" + name, "bin/" + name, filepath.Join(dir, name)} {
		got, err := resolveCommand(command, dir, nil)
		if err != nil || got != command {
			t.Fatalf("slash command %q became %q: %v", command, got, err)
		}
	}
	got, err := resolveCommand(name, dir, []string{"PATH=" + dir})
	if err != nil || got != filepath.Join(dir, name) {
		t.Fatalf("explicit absolute cwd: %q %v", got, err)
	}
	// A missing child PATH must not fall back to the daemon PATH.
	if _, err := resolveCommand("sh", dir, nil); !errors.Is(err, exec.ErrNotFound) {
		t.Fatalf("daemon PATH fallback: %v", err)
	}
}
