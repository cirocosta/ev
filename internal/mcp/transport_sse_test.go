package mcp

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	sdk "github.com/modelcontextprotocol/go-sdk/mcp"
)

func standaloneSSEFixture(
	t *testing.T,
	disable bool,
) (*Manager, *sdk.Server, *atomic.Int32, *atomic.Int32) {
	t.Helper()
	calls, gets := &atomic.Int32{}, &atomic.Int32{}
	server := fixtureServer(calls)
	handler := sdk.NewStreamableHTTPHandler(func(*http.Request) *sdk.Server { return server }, nil)
	httpServer := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodGet {
			gets.Add(1)
			if disable {
				<-r.Context().Done()
				return
			}
			w.WriteHeader(http.StatusMethodNotAllowed)
			return
		}
		if r.Method == http.MethodPost {
			data, err := io.ReadAll(r.Body)
			if err != nil {
				t.Error(err)
				return
			}
			_ = r.Body.Close()
			r.Body = io.NopCloser(bytes.NewReader(data))
			var message struct{ Method string }
			if err = json.Unmarshal(data, &message); err != nil {
				t.Error(err)
				return
			}
			// force the legacy handshake that opens a standalone SSE stream.
			if message.Method == "server/discover" {
				w.WriteHeader(http.StatusBadRequest)
				return
			}
		}
		handler.ServeHTTP(w, r)
	}))
	t.Cleanup(httpServer.Close)
	var definition Server
	data := fmt.Sprintf(`{"transport":"http","url":%q,"operation_timeout_ms":1000}`, httpServer.URL)
	if disable {
		data = strings.TrimSuffix(data, "}") + `,"disable_standalone_sse":true}`
	}
	if err := Decode([]byte(data), &definition); err != nil {
		t.Fatal(err)
	}
	config := testConfig(t)
	if err := config.Save(context.Background(), "fixture", definition); err != nil {
		t.Fatal(err)
	}
	manager, err := Open(context.Background(), config, nil, os.Getenv)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = manager.Close() })
	return manager, server, calls, gets
}

func TestRuntimeHTTPStandaloneSSE(t *testing.T) {
	for _, disable := range []bool{false, true} {
		t.Run(fmt.Sprintf("disabled_%v", disable), func(t *testing.T) {
			manager, _, calls, gets := standaloneSSEFixture(t, disable)
			ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
			defer cancel()
			spec, err := manager.Select(ctx, "fixture", "echo")
			if err != nil {
				t.Fatal(err)
			}
			manager.Definitions()
			_, failed, err := manager.Call(ctx, spec.Name, json.RawMessage(`{}`))
			if err != nil || failed || calls.Load() != 1 {
				t.Fatalf("call: failed=%v err=%v effects=%d", failed, err, calls.Load())
			}
			wantGets := int32(1)
			if disable {
				wantGets = 0
			}
			if gets.Load() != wantGets {
				t.Fatalf("standalone GETs = %d, want %d", gets.Load(), wantGets)
			}
		})
	}
}

func TestRuntimeHTTPNoStandaloneSSERevalidatesSchema(t *testing.T) {
	manager, server, calls, _ := standaloneSSEFixture(t, true)
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
	defer cancel()
	spec, err := manager.Select(ctx, "fixture", "echo")
	if err != nil {
		t.Fatal(err)
	}
	manager.Definitions()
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
	if _, _, err = manager.Call(ctx, spec.Name, json.RawMessage(`{}`)); err == nil {
		t.Fatal("stale schema accepted without a standalone notification stream")
	}
	if calls.Load() != 0 {
		t.Fatal("stale call had an effect")
	}
}
