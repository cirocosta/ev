package cli

import (
	"context"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
)

func TestProjectFlagCompatibility(t *testing.T) {
	for _, tc := range []struct {
		command string
		args    []string
		valid   bool
	}{
		{"", []string{"--project=p", "prompt"}, true},
		{"", []string{"--cwd=/tmp", "prompt"}, true},
		{"", []string{"--base=main"}, false},
		{"", []string{"--project=p", "--cwd="}, false},
		{"", []string{"--project="}, false},
		{"ask", []string{"--project=p", "prompt"}, false},
		{"resume", []string{"--project=p", "id"}, false},
		{"sessions", []string{"--project=p"}, true},
		{"sessions", []string{"--project=p", "--base=main"}, false},
		{"", []string{"--project-retry=" + parentID, "--model=x"}, false},
	} {
		t.Run(tc.command+strings.Join(tc.args, " "), func(t *testing.T) {
			a := app{io: IO{Err: io.Discard}}
			var o options
			_, err := a.parse(tc.command, tc.args, &o, nil)
			if (err == nil) != tc.valid {
				t.Fatalf("valid=%v err=%v", tc.valid, err)
			}
		})
	}
}

func TestProjectImplicitAskRejectsBeforeConnection(t *testing.T) {
	a := app{io: IO{Err: io.Discard}}
	err := a.interactive(context.Background(), []string{"--project=p", "prompt"})
	if err == nil || !strings.Contains(err.Error(), "unsupported") {
		t.Fatalf("got %v", err)
	}
}

func TestSavedProjectRequestImmutableAndBounded(t *testing.T) {
	root := filepath.Join(t.TempDir(), "requests")
	request := server.ProjectCreateRequest{
		ProjectRequest: session.ProjectRequest{
			ID:       parentID,
			Alias:    "original",
			Settings: event.Settings{Model: "pinned"},
		},
		Env: []string{"SECRET=value"},
	}
	if err := saveProjectRequest(root, "remote", request); err != nil {
		t.Fatal(err)
	}
	request.Alias = "changed"
	if err := saveProjectRequest(root, "remote", request); err == nil {
		t.Fatal("overwrote retry input")
	}
	got, err := loadProjectRequest(root, parentID, "remote")
	if err != nil || got.Alias != "original" || got.Settings.Model != "pinned" ||
		len(got.Env) != 0 {
		t.Fatalf("%+v %v", got, err)
	}
	if _, err := loadProjectRequest(root, parentID, "other"); err == nil {
		t.Fatal("changed remote accepted")
	}
	other := filepath.Join(root, childID+".json")
	if err := os.Symlink(filepath.Join(root, parentID+".json"), other); err != nil {
		t.Fatal(err)
	}
	if _, err := loadProjectRequest(root, childID, "remote"); err == nil {
		t.Fatal("symlink accepted")
	}
	if err := os.Remove(other); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(other, []byte(strings.Repeat("x", 65<<10)), 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := loadProjectRequest(root, childID, "remote"); err == nil {
		t.Fatal("oversize accepted")
	}
}

func TestSavedProjectRequestPinsTransportEndpoint(t *testing.T) {
	root := filepath.Join(t.TempDir(), "requests")
	request := server.ProjectCreateRequest{ProjectRequest: session.ProjectRequest{ID: parentID}}
	if err := saveProjectRequest(root, "remote", request, "https://original.example"); err != nil {
		t.Fatal(err)
	}
	if _, err := loadProjectRequest(
		root,
		parentID,
		"remote",
		"https://changed.example",
	); err == nil {
		t.Fatal("retry accepted a changed transport endpoint")
	}
	if _, err := loadProjectRequest(
		root,
		parentID,
		"remote",
		"https://original.example",
	); err != nil {
		t.Fatal(err)
	}
}

func TestProjectRequestPinsCatalogBase(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		if r.URL.Path == "/v1/info" {
			_ = json.NewEncoder(w).
				Encode(server.Info{API: server.API, Capabilities: []string{"projects"}})
			return
		}
		_, _ = io.WriteString(
			w,
			`{"alias":"app","repository":"/srv/app","base_branch":"main","repository_key":"key","endpoint_hash":"hash"}`,
		)
	}))
	defer srv.Close()
	c, err := client.Remote(srv.URL, "", "test")
	if err != nil {
		t.Fatal(err)
	}
	target := target{client: c}
	for _, tc := range []struct{ name, override, want string }{
		{"catalog default", "", "main"},
		{"explicit override", "release/next", "release/next"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			a := app{paths: paths{State: t.TempDir()}}
			request, err := a.projectRequest(
				t.Context(),
				target,
				&options{
					project: "app",
					base:    tc.override,
					present: map[string]bool{"base": tc.override != ""},
				},
			)
			if err != nil {
				t.Fatal(err)
			}
			if request.Base == nil || *request.Base != tc.want {
				t.Fatalf("base = %v, want %q", request.Base, tc.want)
			}
			retry, err := a.projectRequest(t.Context(), target, &options{projectRetry: request.ID})
			if err != nil || !reflect.DeepEqual(request, retry) {
				t.Fatalf("retry = %+v, err = %v; want %+v", retry, err, request)
			}
		})
	}
}

func TestProjectRequestRetryPreservesOmittedBase(t *testing.T) {
	a := app{paths: paths{State: t.TempDir()}}
	c, err := client.Remote("http://127.0.0.1:1", "", "test")
	if err != nil {
		t.Fatal(err)
	}
	request := server.ProjectCreateRequest{
		ProjectRequest: session.ProjectRequest{ID: parentID, Alias: "old"},
	}
	if err := saveProjectRequest(
		filepath.Join(a.paths.State, "project-requests"),
		"",
		request,
		c.Endpoint(),
	); err != nil {
		t.Fatal(err)
	}
	got, err := a.projectRequest(t.Context(), target{client: c}, &options{projectRetry: parentID})
	if err != nil || !reflect.DeepEqual(got, request) {
		t.Fatalf("retry = %+v, err = %v; want %+v", got, err, request)
	}
}
