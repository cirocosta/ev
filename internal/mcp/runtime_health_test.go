package mcp

import (
	"context"
	"encoding/json"
	"net/http"
	"strings"
	"testing"

	sdk "github.com/modelcontextprotocol/go-sdk/mcp"
)

func TestRuntimeSearchReportsSanitizedFailures(t *testing.T) {
	t.Run("sign-in required", func(t *testing.T) {
		original, config, _, _ := runtimeFixture(t)
		_ = original.Close()
		entries, err := config.List(t.Context())
		if err != nil {
			t.Fatal(err)
		}
		server := entries[0].Server
		server.OAuth = &OAuthConfig{}
		if err := config.Save(t.Context(), "fixture", server); err != nil {
			t.Fatal(err)
		}
		manager, err := Open(t.Context(), config, nil, nil)
		if err != nil {
			t.Fatal(err)
		}
		defer func() { _ = manager.Close() }()
		if matches, err := manager.Search(t.Context(), ""); err != nil || len(matches) != 0 {
			t.Fatalf("search = %v, %v", matches, err)
		}
		data, _ := json.Marshal(manager.Health())
		if !strings.Contains(string(data), "ev mcp auth fixture") {
			t.Fatalf("missing sign-in diagnostic: %s", data)
		}
	})
	t.Run("invalid catalog", func(t *testing.T) {
		manager, _, server, _ := runtimeFixture(t)
		server.AddTool(&sdk.Tool{
			Name: "bad", Description: strings.Repeat("private-catalog-content", 1024),
			InputSchema: map[string]any{"type": "object"},
		}, nil)
		matches, err := manager.Search(context.Background(), "")
		if err != nil || len(matches) != 0 {
			t.Fatalf("search = %v, %v", matches, err)
		}
		data, _ := json.Marshal(manager.Health())
		if !strings.Contains(string(data), "catalog") ||
			strings.Contains(string(data), "private-catalog-content") {
			t.Fatalf("missing or unsanitized catalog diagnostic: %s", data)
		}
	})
}

// A failure other than connecting, such as a canceled search, must not
// disable the server for the rest of the turn.
func TestRuntimeTransientFailureIsRetried(t *testing.T) {
	m, _ := interceptedRuntime(t, func(http.ResponseWriter, *http.Request) {})
	canceled, cancel := context.WithCancel(t.Context())
	cancel()
	if _, err := m.Search(canceled, ""); err == nil {
		t.Fatal("canceled search succeeded")
	}
	matches, err := m.Search(t.Context(), "echo")
	if err != nil || len(matches) == 0 {
		t.Fatalf("search after cancel = %v, %v", matches, err)
	}
	if h := m.Health(); h[0].Status != "connected" || h[0].Error != "" {
		t.Fatalf("health = %+v", h)
	}
}
