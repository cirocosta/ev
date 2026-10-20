package server

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"
)

func TestProjectCatalogCapabilities(t *testing.T) {
	path := filepath.Join(t.TempDir(), "settings.json")
	if err := os.WriteFile(
		path,
		[]byte(
			`{"projects":{"sample":{"repository":"https://example.com/org/repo.git","base_branch":"main"}}}`,
		),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	for _, configured := range []bool{false, true} {
		config := Config{}
		if configured {
			config.ProjectSettings = path
		}
		h := routes(config, true)
		w := httptest.NewRecorder()
		h.ServeHTTP(w, httptest.NewRequest("GET", "/v1/info", nil))
		var info Info
		if err := json.Unmarshal(w.Body.Bytes(), &info); err != nil {
			t.Fatal(err)
		}
		if !slices.Contains(info.Capabilities, "session-delete") ||
			!slices.Contains(info.Capabilities, "workspace-files") {
			t.Fatalf("missing capabilities: %v", info.Capabilities)
		}
		if slices.Contains(info.Capabilities, "projects") != configured {
			t.Fatalf("capabilities=%v", info.Capabilities)
		}
		for _, path := range []string{"/v1/projects", "/v1/projects/sample"} {
			w = httptest.NewRecorder()
			h.ServeHTTP(w, httptest.NewRequest("GET", path, nil))
			if configured &&
				(w.Code != 200 || !strings.Contains(w.Body.String(), "endpoint_hash")) {
				t.Fatalf("%s: %d %s", path, w.Code, w.Body)
			}
			if !configured && w.Code == 200 {
				t.Fatal("unsupported catalog accepted")
			}
		}
	}
}

func TestProjectStreamBoundsAndTerminal(t *testing.T) {
	w := httptest.NewRecorder()
	if !sendProjectFrame(w, ProjectFrame{Type: "error", Message: strings.Repeat("x", 257<<10)}) {
		t.Fatal("write failed")
	}
	var frame ProjectFrame
	if err := json.Unmarshal(
		w.Body.Bytes(),
		&frame,
	); err != nil || frame.Type != "error" ||
		len(frame.Message) > 1024 {
		t.Fatalf("%+v %v", frame, err)
	}
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	done := make(chan struct{})
	go func() {
		(&handler{}).projectStream(
			ctx,
			httptest.NewRecorder(),
			make(chan ProjectFrame),
			make(chan string),
		)
		close(done)
	}()
	select {
	case <-done:
	case <-time.After(time.Second):
		t.Fatal("cancellation blocked")
	}
}

type failedProjectWriter struct{ http.ResponseWriter }

func (failedProjectWriter) Write([]byte) (int, error) { return 0, errors.New("disconnected") }
func TestProjectStreamWriteFailureReturns(t *testing.T) {
	done := make(chan struct{})
	go func() {
		(&handler{}).projectStream(
			context.Background(),
			failedProjectWriter{httptest.NewRecorder()},
			make(chan ProjectFrame),
			make(chan string),
		)
		close(done)
	}()
	select {
	case <-done:
	case <-time.After(time.Second):
		t.Fatal("write failure blocked stream")
	}
}

func TestProjectRequestRejectsMalformedInputBeforeProvisioning(t *testing.T) {
	h := routes(Config{ProjectSettings: "unused"}, true)
	for _, body := range []string{
		`{"unknown":true}`,
		`{} {}`,
		`{"id":`,
		`{"alias":"` + strings.Repeat("x", 65<<10) + `"}`,
	} {
		w := httptest.NewRecorder()
		h.ServeHTTP(w, httptest.NewRequest("POST", "/v1/project-sessions", strings.NewReader(body)))
		if w.Code != http.StatusBadRequest {
			t.Fatalf("invalid request returned %d: %s", w.Code, w.Body)
		}
	}
}
