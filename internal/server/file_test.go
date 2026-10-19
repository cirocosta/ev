package server

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/session"
)

func TestNativeFileHTTPReadSaveControlConflict(t *testing.T) {
	manager, _ := newManager(t)
	cwd := t.TempDir()
	if err := os.WriteFile(filepath.Join(cwd, "note"), []byte("before"), 0o600); err != nil {
		t.Fatal(err)
	}
	s, err := manager.Create(
		event.NewID(),
		cwd,
		os.Environ(),
		event.Settings{Model: "fake", Permissions: event.FullAccess},
		nil,
	)
	if err != nil {
		t.Fatal(err)
	}
	s.Claim("test")
	h := Handler(Config{Sessions: manager, Dir: t.TempDir()}, true, "")
	route := "/v1/sessions/" + s.Info().ID + "/file"
	read := get(h, route+"?path=note", "watcher")
	if read.Code != http.StatusOK {
		t.Fatalf("watcher read: %d %s", read.Code, read.Body)
	}
	var file session.File
	if err := json.NewDecoder(read.Body).Decode(&file); err != nil {
		t.Fatal(err)
	}
	if file.Path != "note" || file.Content != "before" || file.Version == "" {
		t.Fatalf("file: %+v", file)
	}
	s.Claim("other")
	file.Content = "after"
	denied := post(t, h, route, file)
	var body ErrorBody
	if err := json.NewDecoder(denied.Body).Decode(&body); err != nil {
		t.Fatal(err)
	}
	if denied.Code != http.StatusConflict || body.Code != CodeNotController {
		t.Fatalf("control: %d %+v", denied.Code, body)
	}
	s.Claim("test")
	saved := post(t, h, route, file)
	if saved.Code != http.StatusOK {
		t.Fatalf("save: %d %s", saved.Code, saved.Body)
	}
	conflict := post(t, h, route, file)
	if err := json.NewDecoder(conflict.Body).Decode(&body); err != nil {
		t.Fatal(err)
	}
	if conflict.Code != http.StatusConflict || body.Code != "conflict" {
		t.Fatalf("conflict: %d %+v", conflict.Code, body)
	}
	for _, path := range []string{"../note", ".git/config"} {
		if response := get(h, route+"?path="+path, "watcher"); response.Code == http.StatusOK {
			t.Fatalf("unsafe path: %s", path)
		}
	}
}

func TestNativeFilePartialCommitErrorsStayExplicit(t *testing.T) {
	for _, code := range []string{"saved_unrecorded", "saved_uncertain"} {
		t.Run(code, func(t *testing.T) {
			response := httptest.NewRecorder()
			failWith(response, &session.SavedError{Code: code, Cause: os.ErrClosed})
			var body ErrorBody
			if err := json.NewDecoder(response.Body).Decode(&body); err != nil {
				t.Fatal(err)
			}
			if response.Code != http.StatusInternalServerError || body.Code != code ||
				!strings.Contains(body.Error, "file saved") {
				t.Fatalf("partial commit: %d %+v", response.Code, body)
			}
		})
	}
}
