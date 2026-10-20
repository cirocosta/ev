package server

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"syscall"
	"time"

	"github.com/cirocosta/ev/internal/mcp"
)

// MCPList is a redacted configuration catalog, optionally with explicit probe results.
type MCPList struct {
	Servers []mcp.Entry  `json:"servers"`
	Health  []mcp.Health `json:"health,omitempty"`
}

// MCPMutation changes profile configuration or exact-fingerprint project trust.
type MCPMutation struct {
	File        string      `json:"file,omitempty"`
	Action      string      `json:"action"`
	Name        string      `json:"name"`
	Server      *mcp.Server `json:"server,omitempty"`
	Fingerprint string      `json:"fingerprint,omitempty"`
}

func (h *handler) mcpRoutes(mux *http.ServeMux) {
	mux.HandleFunc("GET /v1/mcp", h.listMCP)
	mux.HandleFunc("GET /v1/mcp/{name}", h.showMCP)
	mux.HandleFunc("POST /v1/mcp", h.mutateMCP)
}

func (h *handler) mcpConfig(r *http.Request) mcp.Config {
	return mcp.Config{
		ProfileDir: h.config.MCPDir,
		Workspace:  cmp.Or(r.URL.Query().Get("cwd"), h.config.Dir),
	}
}

func (h *handler) mcpLocal(w http.ResponseWriter) bool {
	if h.trusted {
		return true
	}
	fail(
		w,
		http.StatusForbidden,
		CodeForbidden,
		errors.New("manage MCP on its machine through the local Unix socket"),
	)
	return false
}

func (h *handler) listMCP(w http.ResponseWriter, r *http.Request) {
	connect := r.URL.Query().Get("connect")
	if connect != "" && connect != "1" {
		fail(w, 400, CodeInvalid, errors.New("connect must be 1"))
		return
	}
	if connect == "1" && !h.mcpLocal(w) {
		return
	}
	config := h.mcpConfig(r)
	entries, err := config.List(r.Context())
	if err != nil {
		mcpFailure(w)
		return
	}
	result := MCPList{Servers: entries}
	if connect == "1" {
		result.Health, err = h.probeMCP(r.Context(), config)
		if err != nil {
			mcpFailure(w)
			return
		}
	}
	reply(w, result)
}

func (h *handler) probeMCP(ctx context.Context, config mcp.Config) ([]mcp.Health, error) {
	ctx, cancel := context.WithTimeout(ctx, 20*time.Second)
	defer cancel()
	getenv := h.config.MCPGetenv
	if getenv == nil {
		getenv = os.Getenv
	}
	manager, err := mcp.Open(ctx, config, os.Environ(), getenv)
	if err != nil {
		return nil, err
	}
	defer func() { _ = manager.Close() }()
	return manager.Probe(ctx), nil
}

func (h *handler) showMCP(w http.ResponseWriter, r *http.Request) {
	if !h.mcpLocal(w) {
		return
	}
	entries, err := h.mcpConfig(r).List(r.Context())
	if err != nil {
		mcpFailure(w)
		return
	}
	for _, entry := range entries {
		if entry.Name == r.PathValue("name") {
			reply(w, struct {
				Entry  mcp.Entry  `json:"entry"`
				Server mcp.Server `json:"server"`
			}{entry, entry.Server})
			return
		}
	}
	fail(w, 404, CodeNotFound, errors.New("MCP server not found"))
}

func (h *handler) mutateMCP(w http.ResponseWriter, r *http.Request) {
	if !h.mcpLocal(w) {
		return
	}
	data, err := io.ReadAll(http.MaxBytesReader(w, r.Body, 1<<20))
	var request MCPMutation
	if err != nil || mcp.Decode(data, &request) != nil {
		fail(w, 400, CodeInvalid, errors.New("invalid MCP request"))
		return
	}
	if err = applyMCP(r.Context(), h.mcpConfig(r), request); err != nil {
		mcpFailure(w)
		return
	}
	reply(w, json.RawMessage(`{}`))
}

func applyMCP(ctx context.Context, c mcp.Config, r MCPMutation) error {
	switch r.Action {
	case "add":
		if r.File != "" {
			definition, err := readMCPFile(c.Workspace, r.File)
			if err != nil {
				return err
			}
			r.Server = &definition
		}
		if r.Server == nil {
			return errors.New("missing server")
		}
		return c.Save(ctx, r.Name, *r.Server)
	case "remove":
		return c.Remove(ctx, r.Name)
	case "enable", "disable":
		return c.Enable(ctx, r.Name, r.Action == "enable")
	case "approve", "reject":
		return c.Trust(ctx, r.Name, r.Fingerprint, r.Action)
	default:
		return errors.New("invalid MCP action")
	}
}

func mcpFailure(w http.ResponseWriter) {
	fail(
		w,
		400,
		CodeInvalid,
		errors.New("MCP operation failed; inspect the local configuration and current fingerprint"),
	)
}

func readMCPFile(workspace, path string) (mcp.Server, error) {
	var definition mcp.Server
	if !filepath.IsAbs(path) {
		path = filepath.Join(workspace, path)
	}
	f, err := os.OpenFile(path, os.O_RDONLY|syscall.O_NOFOLLOW|syscall.O_NONBLOCK, 0)
	if err != nil {
		return definition, err
	}
	defer func() { _ = f.Close() }()
	stat, err := f.Stat()
	if err != nil {
		return definition, err
	}
	if !stat.Mode().IsRegular() {
		return definition, errors.New("definition must be regular")
	}
	data, err := io.ReadAll(io.LimitReader(f, (1<<20)+1))
	if err != nil {
		return definition, err
	}
	err = mcp.Decode(data, &definition)
	return definition, err
}
