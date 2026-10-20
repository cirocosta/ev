package mcp

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"os/signal"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"sync/atomic"
	"syscall"
	"testing"
	"time"

	sdk "github.com/modelcontextprotocol/go-sdk/mcp"
)

func fixtureServer(calls *atomic.Int32) *sdk.Server {
	s := sdk.NewServer(&sdk.Implementation{Name: "fixture", Version: "1"}, nil)
	s.AddTool(
		&sdk.Tool{
			Name:        "echo",
			Description: "Echo text",
			InputSchema: json.RawMessage(
				`{"type":"object","properties":{"text":{"type":"string"}}}`,
			),
		},
		func(context.Context, *sdk.CallToolRequest) (*sdk.CallToolResult, error) {
			calls.Add(1)
			return &sdk.CallToolResult{
				Content:           []sdk.Content{&sdk.TextContent{Text: "effect"}},
				StructuredContent: map[string]any{"ok": true},
			}, nil
		},
	)
	return s
}

func runtimeFixture(t *testing.T) (*Manager, Config, *sdk.Server, *atomic.Int32) {
	t.Helper()
	calls := &atomic.Int32{}
	server := fixtureServer(calls)
	handler := sdk.NewStreamableHTTPHandler(func(*http.Request) *sdk.Server { return server }, nil)
	httpServer := httptest.NewServer(handler)
	t.Cleanup(httpServer.Close)
	config := Config{ProfileDir: t.TempDir(), Workspace: t.TempDir()}
	if err := config.Save(
		context.Background(),
		"fixture",
		Server{Transport: "http", URL: httpServer.URL},
	); err != nil {
		t.Fatal(err)
	}
	m, err := Open(context.Background(), config, os.Environ(), os.Getenv)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = m.Close() })
	return m, config, server, calls
}

func TestRuntimeSelectionAndTurnReset(t *testing.T) {
	m, c, _, calls := runtimeFixture(t)
	ctx := context.Background()
	if got := m.Health(); len(got) != 1 || got[0].Status != "not connected" {
		t.Fatalf("open connected: %+v", got)
	}
	matches, err := m.Search(ctx, "echo")
	if err != nil || len(matches) != 1 {
		t.Fatalf("search: %+v %v", matches, err)
	}
	spec, err := m.Select(ctx, "fixture", "echo")
	if err != nil {
		t.Fatal(err)
	}
	if _, _, ok := m.Lookup(spec.Name); ok {
		t.Fatal("pending selection active")
	}
	if _, _, err = m.Call(ctx, spec.Name, json.RawMessage(`{}`)); err == nil {
		t.Fatal("same-request call accepted")
	}
	if calls.Load() != 0 {
		t.Fatal("pending call had effect")
	}
	if len(m.Definitions()) != 1 {
		t.Fatal("not advertised")
	}
	text, failed, err := m.Call(ctx, spec.Name, json.RawMessage(`{}`))
	if err != nil || failed || !strings.Contains(text, "effect") ||
		!strings.Contains(text, `"ok":true`) {
		t.Fatalf("call: %q %v %v", text, failed, err)
	}
	fresh, err := Open(ctx, c, nil, os.Getenv)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = fresh.Close() }()
	if len(fresh.Definitions()) != 0 {
		t.Fatal("selection leaked turns")
	}
	if calls.Load() != 1 {
		t.Fatalf("calls %d", calls.Load())
	}
}

func TestRuntimeRevalidateDefinitionAndSchema(t *testing.T) {
	for _, change := range []string{"definition", "schema"} {
		t.Run(change, func(t *testing.T) {
			m, c, server, calls := runtimeFixture(t)
			ctx := context.Background()
			spec, err := m.Select(ctx, "fixture", "echo")
			if err != nil {
				t.Fatal(err)
			}
			m.Definitions()
			if change == "definition" {
				entries, err := c.List(ctx)
				if err != nil {
					t.Fatal(err)
				}
				replacement := entries[0].Server
				replacement.Headers = map[string]string{"X-New": "changed"}
				if err = c.Save(ctx, "fixture", replacement); err != nil {
					t.Fatal(err)
				}
			} else {
				server.AddTool(
					&sdk.Tool{
						Name:        "echo",
						InputSchema: json.RawMessage(`{"type":"object","required":["new"]}`),
					},
					func(context.Context, *sdk.CallToolRequest) (*sdk.CallToolResult, error) {
						calls.Add(1)
						return &sdk.CallToolResult{}, nil
					},
				)
			}
			if _, _, err = m.Call(ctx, spec.Name, json.RawMessage(`{}`)); err == nil {
				t.Fatal("stale selection accepted")
			}
			if calls.Load() != 0 {
				t.Fatal("stale call had effect")
			}
		})
	}
}

func TestRuntimeNotificationRace(t *testing.T) {
	m, _, _, _ := runtimeFixture(t)
	ctx := context.Background()
	spec, err := m.Select(ctx, "fixture", "echo")
	if err != nil {
		t.Fatal(err)
	}
	m.Definitions()
	var wg sync.WaitGroup
	wg.Go(func() {
		for range 100 {
			m.markDirty("fixture")
		}
	})
	wg.Go(func() {
		for range 100 {
			m.Definitions()
			m.Lookup(spec.Name)
		}
	})

	wg.Go(func() {
		for range 5 {
			if _, _, err := m.Call(ctx, spec.Name, json.RawMessage(`{}`)); err != nil {
				t.Error(err)
			}
		}
	})
	wg.Wait()
	if _, _, err := m.Call(ctx, spec.Name, json.RawMessage(`{}`)); err != nil {
		t.Fatal(err)
	}
}

func TestBoundedBody(t *testing.T) {
	b := &boundedBody{
		ReadCloser: io.NopCloser(strings.NewReader(strings.Repeat("x", 100))),
		left:       16,
	}
	data, err := io.ReadAll(b)
	if err == nil || len(data) != 16 {
		t.Fatalf("bound: %d %v", len(data), err)
	}
}

func TestRuntimeHelperProcess(_ *testing.T) {
	if os.Getenv("EV_MCP_HELPER") != "1" {
		return
	}
	if marker := os.Getenv("EV_MCP_MARKER"); marker != "" {
		_ = os.WriteFile(marker, []byte(strconv.Itoa(os.Getpid())), 0o600)
	}
	if os.Getenv("EV_MCP_BLOCK") == "1" {
		signal.Ignore(syscall.SIGTERM)
		for {
			time.Sleep(time.Hour)
		}
	}
	if os.Getenv("EV_MCP_OVERSIZE") == "1" {
		_, _ = io.WriteString(os.Stdout, strings.Repeat("x", maxMessage+1024)+"\n")
		_, _ = io.Copy(io.Discard, os.Stdin)
		os.Exit(0)
	}
	var calls atomic.Int32
	server := fixtureServer(&calls)
	server.AddTool(
		&sdk.Tool{Name: "identity", InputSchema: json.RawMessage(`{"type":"object"}`)},
		func(context.Context, *sdk.CallToolRequest) (*sdk.CallToolResult, error) {
			cwd, _ := os.Getwd()
			return &sdk.CallToolResult{
				Content: []sdk.Content{
					&sdk.TextContent{Text: cwd + "\n" + os.Getenv("EV_MCP_TEST_VALUE")},
				},
			}, nil
		},
	)
	session, err := server.Connect(
		context.Background(),
		&sdk.IOTransport{Reader: os.Stdin, Writer: os.Stdout},
		nil,
	)
	if err != nil {
		os.Exit(2)
	}
	_ = session.Wait()
	os.Exit(0)
}

func TestRuntimeStdio(t *testing.T) {
	c := Config{ProfileDir: t.TempDir(), Workspace: t.TempDir()}
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	err = c.Save(
		context.Background(),
		"helper",
		Server{
			Transport: "stdio",
			Command:   exe,
			Args:      []string{"-test.run=^TestRuntimeHelperProcess$"},
			Env:       map[string]string{"EV_MCP_HELPER": "1"},
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	m, err := Open(context.Background(), c, os.Environ(), os.Getenv)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Close() }()
	spec, err := m.Select(context.Background(), "helper", "echo")
	if err != nil {
		t.Fatal(err)
	}
	m.Definitions()
	if _, _, err = m.Call(context.Background(), spec.Name, json.RawMessage(`{}`)); err != nil {
		t.Fatal(err)
	}
	start := time.Now()
	_ = m.Close()
	if time.Since(start) > 4*time.Second {
		t.Fatal("shutdown exceeded bound")
	}
}

func TestRuntimeCancelledContext(t *testing.T) {
	m, _, _, _ := runtimeFixture(t)
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	_, err := m.Select(ctx, "fixture", "echo")
	if !errors.Is(err, context.Canceled) {
		t.Fatalf("lost cancellation: %v", err)
	}
}

func TestRuntimeStdioLimitsAndIdentity(t *testing.T) {
	for _, oversize := range []bool{false, true} {
		t.Run(fmt.Sprint(oversize), func(t *testing.T) {
			c := Config{ProfileDir: t.TempDir(), Workspace: t.TempDir()}
			exe, err := os.Executable()
			if err != nil {
				t.Fatal(err)
			}
			env := map[string]string{"EV_MCP_HELPER": "1", "EV_MCP_TEST_VALUE": "override"}
			if oversize {
				env["EV_MCP_OVERSIZE"] = "1"
			}
			if err = c.Save(
				context.Background(),
				"helper",
				Server{
					Transport: "stdio",
					Command:   exe,
					Args:      []string{"-test.run=^TestRuntimeHelperProcess$"},
					Env:       env,
				},
			); err != nil {
				t.Fatal(err)
			}
			m, err := Open(
				context.Background(),
				c,
				append(os.Environ(), "EV_MCP_TEST_VALUE=base"),
				os.Getenv,
			)
			if err != nil {
				t.Fatal(err)
			}
			defer func() { _ = m.Close() }()
			ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
			defer cancel()
			spec, err := m.Select(ctx, "helper", "identity")
			if oversize {
				if err == nil {
					t.Fatal("oversized stdout accepted")
				}
				return
			}
			if err != nil {
				t.Fatal(err)
			}
			m.Definitions()
			text, _, err := m.Call(ctx, spec.Name, json.RawMessage(`{}`))
			if err != nil {
				t.Fatal(err)
			}
			canonical, err := c.canonical()
			if err != nil {
				t.Fatal(err)
			}
			if text != canonical+"\noverride" {
				t.Fatalf("process identity: %q", text)
			}
		})
	}
}

func TestRuntimeNoLaunchAndCancelledStubbornHandshake(t *testing.T) {
	c := Config{ProfileDir: t.TempDir(), Workspace: t.TempDir()}
	marker := filepath.Join(t.TempDir(), "started")
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	if err = c.Save(
		context.Background(),
		"helper",
		Server{
			Transport: "stdio",
			Command:   exe,
			Args:      []string{"-test.run=^TestRuntimeHelperProcess$"},
			Env: map[string]string{
				"EV_MCP_HELPER": "1",
				"EV_MCP_BLOCK":  "1",
				"EV_MCP_MARKER": marker,
			},
		},
	); err != nil {
		t.Fatal(err)
	}
	m, err := Open(context.Background(), c, os.Environ(), os.Getenv)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Close() }()
	if _, err = c.List(context.Background()); err != nil {
		t.Fatal(err)
	}
	if _, err = os.Stat(marker); !errors.Is(err, os.ErrNotExist) {
		t.Fatal("open or list launched process")
	}
	ctx, cancel := context.WithTimeout(context.Background(), 200*time.Millisecond)
	defer cancel()
	start := time.Now()
	_, err = m.Select(ctx, "helper", "echo")
	if !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("handshake cancellation: %v", err)
	}
	if time.Since(start) > 3*time.Second {
		t.Fatal("shutdown exceeded bound")
	}
	data, err := os.ReadFile(marker)
	if err != nil {
		t.Fatal(err)
	}
	pid, err := strconv.Atoi(string(data))
	if err != nil {
		t.Fatal(err)
	}
	if err = syscall.Kill(pid, 0); !errors.Is(err, syscall.ESRCH) {
		t.Fatalf("child survived cancellation: %v", err)
	}
}
