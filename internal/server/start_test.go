package server

import (
	"encoding/json"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/session"
)

func TestCreateExecutionHostHome(t *testing.T) {
	home, err := os.UserHomeDir()
	if err != nil {
		t.Fatal(err)
	}
	manager, _ := newManager(t)
	h := Handler(Config{Sessions: manager, Dir: t.TempDir()}, true, "")
	for _, cwd := range []string{"~", "~/", "~/../" + filepath.Base(home)} {
		w := post(
			t,
			h,
			"/v1/sessions",
			map[string]any{
				"id":          event.NewID(),
				"cwd":         cwd,
				"permissions": event.FullAccess,
				"env":         []string{"HOME=/untrusted"},
			},
		)
		var info session.Info
		if err := json.Unmarshal(w.Body.Bytes(), &info); err != nil {
			t.Fatal(err)
		}
		if w.Code != 200 || filepath.Clean(info.Cwd) != filepath.Clean(home) {
			t.Fatalf("%s: %d %s", cwd, w.Code, w.Body)
		}
	}
}

func TestCreateGeneralHTTP(t *testing.T) {
	manager, dir := newManager(t)
	h := Handler(Config{Sessions: manager, Dir: t.TempDir()}, true, "")
	id := event.NewID()
	w := post(
		t,
		h,
		"/v1/sessions",
		map[string]any{"id": id, "general": true, "permissions": event.FullAccess},
	)
	var info map[string]any
	if err := json.Unmarshal(w.Body.Bytes(), &info); err != nil {
		t.Fatal(err)
	}
	if w.Code != 200 || info["general"] != true ||
		info["cwd"] != filepath.Join(dir, "general", id) {
		t.Fatalf("%d %s", w.Code, w.Body)
	}
	for _, extra := range []map[string]any{{"cwd": t.TempDir()}, {"parent": map[string]any{"session": id, "call": "call"}}} {
		extra["general"], extra["id"], extra["permissions"] = true, event.NewID(), event.FullAccess
		w := post(t, h, "/v1/sessions", extra)
		if w.Code != 400 {
			t.Fatalf("constraints: %d %s", w.Code, w.Body)
		}
	}
}

func TestCreateRejectsShellExpansion(t *testing.T) {
	manager, _ := newManager(t)
	h := Handler(Config{Sessions: manager, Dir: t.TempDir()}, true, "")
	for _, cwd := range []string{"~root", "~root/", "$HOME", "relative"} {
		w := post(
			t,
			h,
			"/v1/sessions",
			CreateRequest{ID: event.NewID(), Cwd: cwd, Permissions: event.FullAccess},
		)
		if w.Code != 400 {
			t.Fatalf("%s: %d %s", cwd, w.Code, w.Body)
		}
	}
}

func TestGeneralCapability(t *testing.T) {
	w := httptest.NewRecorder()
	routes(Config{}, true).ServeHTTP(w, httptest.NewRequest("GET", "/v1/info", nil))
	var info Info
	if err := json.Unmarshal(w.Body.Bytes(), &info); err != nil {
		t.Fatal(err)
	}
	if !slices.Contains(info.Capabilities, "general-sessions") {
		t.Fatalf("capabilities: %v", info.Capabilities)
	}
}
