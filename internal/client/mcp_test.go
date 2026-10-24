package client

import (
	"bytes"
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/cirocosta/ev/internal/mcp"
	"github.com/cirocosta/ev/internal/server"
)

func TestMCPRemoteAuthority(t *testing.T) {
	ctx := context.Background()
	config := mcp.Config{ProfileDir: t.TempDir(), Workspace: t.TempDir()}
	if err := config.Save(
		ctx,
		"execution-host",
		mcp.Server{
			Transport: "stdio",
			Command:   "do-not-run",
			Env:       map[string]string{"SECRET": "host-secret"},
		},
	); err != nil {
		t.Fatal(err)
	}
	ts := httptest.NewServer(
		server.Handler(
			server.Config{MCPDir: config.ProfileDir, Dir: config.Workspace},
			false,
			"token",
		),
	)
	defer ts.Close()
	c, err := Remote(ts.URL, "token", "test")
	if err != nil {
		t.Fatal(err)
	}
	result, err := c.MCPList(ctx, "", false)
	if err != nil {
		t.Fatal(err)
	}
	if len(result.Servers) != 1 || result.Servers[0].Name != "execution-host" {
		t.Fatalf("wrong host: %+v", result)
	}
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, ts.URL+"/v1/mcp", nil)
	if err != nil {
		t.Fatal(err)
	}
	request.Header.Set("Authorization", "Bearer token")
	request.Header.Set(server.HeaderClient, "test")
	response, err := http.DefaultClient.Do(request)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = response.Body.Close() }()
	data, err := io.ReadAll(response.Body)
	if err != nil {
		t.Fatal(err)
	}
	if bytes.Contains(data, []byte("do-not-run")) || bytes.Contains(data, []byte("host-secret")) {
		t.Fatal("raw definition leaked")
	}

	if _, err := c.MCPShow(ctx, "", "execution-host"); !IsCode(err, server.CodeForbidden) {
		t.Fatalf("show: %v", err)
	}
	if _, err := c.MCPList(ctx, "", true); !IsCode(err, server.CodeForbidden) {
		t.Fatalf("probe: %v", err)
	}
	if err := c.MCPMutate(
		ctx,
		"",
		server.MCPMutation{Action: "remove", Name: "execution-host"},
	); !IsCode(
		err,
		server.CodeForbidden,
	) {
		t.Fatalf("remove: %v", err)
	}
}
