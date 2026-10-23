package cli

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
)

func listingAPI(t *testing.T, infos []session.Info, machines []server.Machine) *httptest.Server {
	t.Helper()
	s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var result any
		switch r.URL.Path {
		case "/v1/info":
			result = server.Info{API: server.API, Capabilities: []string{"projects"}}
		case "/v1/sessions":
			result = infos
		case "/v1/machines":
			result = machines
		case "/v1/projects/work":
			result = server.ConfiguredProject{Alias: "work", RepositoryKey: "repo"}
		default:
			t.Errorf("unexpected API request: %s %s", r.Method, r.URL.Path)
			http.NotFound(w, r)
			return
		}
		w.Header().Set("Content-Type", "application/json")
		if err := json.NewEncoder(w).Encode(result); err != nil {
			t.Errorf("encode response: %v", err)
		}
	}))
	t.Cleanup(s.Close)
	return s
}

func assertListingRows(t *testing.T, output string, want []string) {
	t.Helper()
	lines := strings.Split(strings.TrimSpace(output), "\n")
	if got := strings.Join(
		strings.Fields(lines[0]),
		" ",
	); got != "ID MACHINE PARENT STATUS UPDATED DIRECTORY TITLE" {
		t.Fatalf("header = %q", got)
	}
	var got []string
	for _, line := range lines[1:] {
		fields := strings.Fields(line)
		if len(fields) < 4 {
			t.Fatalf("incomplete row: %q", line)
		}
		got = append(got, fields[0]+"@"+fields[1]+":"+fields[3])
	}
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("rows = %v, want %v\n%s", got, want, output)
	}
}

func TestListingIntegrationExplicitRemote(t *testing.T) {
	api := listingAPI(t, []session.Info{
		{ID: "child", Status: "running", Parent: &event.Parent{Session: "absent"}},
		{ID: "closed", Status: "closed"},
		{ID: "root", Status: "running"},
	}, nil)
	for _, tt := range []struct {
		name  string
		flags []string
		want  []string
	}{
		{"default", nil, []string{"child@fixture:running", "closed@fixture:closed", "root@fixture:running"}},
		{"status", []string{"--status=running"}, []string{"child@fixture:running", "root@fixture:running"}},
		{"intersection", []string{"--status=running", "--top-level"}, []string{"root@fixture:running"}},
		{"header-only", []string{"--status=question"}, nil},
	} {
		t.Run(tt.name, func(t *testing.T) {
			var out, diagnostics strings.Builder
			a := app{paths: paths{State: t.TempDir()}, io: IO{Out: &out, Err: &diagnostics}}
			// A configured remote keeps sessions away from local discovery/startup.
			if err := a.paths.saveRemotes(t.Context(), remoteFile{Remotes: map[string]remote{
				"fixture": {URL: api.URL},
			}}); err != nil {
				t.Fatal(err)
			}
			args := append([]string{"--remote=fixture"}, tt.flags...)
			if err := a.sessions(t.Context(), args); err != nil {
				t.Fatal(err)
			}
			assertListingRows(t, out.String(), tt.want)
			if diagnostics.Len() != 0 {
				t.Fatalf("unexpected diagnostics: %s", &diagnostics)
			}
		})
	}
}

func TestListingIntegrationProjectFederation(t *testing.T) {
	other := listingAPI(t, []session.Info{
		{ID: "same", Repo: "repo", Status: "running"},
		{ID: "foreign", Repo: "other", Status: "running"},
		{ID: "child", Repo: "repo", Status: "running", Parent: &event.Parent{Session: "absent"}},
		{ID: "idle", Repo: "repo", Status: "idle"},
	}, nil)
	api := listingAPI(t, nil, []server.Machine{{Name: "other", URL: other.URL}})
	c, err := client.Remote(api.URL, "", "listing-test")
	if err != nil {
		t.Fatal(err)
	}
	infos := []session.Info{
		{ID: "same", Repo: "repo", Status: "running"},
		{ID: "closed", Repo: "repo", Status: "closed"},
		{ID: "foreign", Repo: "other", Status: "running"},
	}
	for _, tt := range []struct {
		name      string
		remote    string
		selection sessionSelection
		want      []string
	}{
		{"default", "", sessionSelection{}, []string{"same@origin:running", "closed@origin:closed", "same@other:running", "child@other:running", "idle@other:idle"}},
		{"intersection", "", sessionSelection{statuses: "running", supplied: true, topLevel: true}, []string{"same@origin:running", "same@other:running"}},
		{"explicit-remote", "origin", sessionSelection{statuses: "running", supplied: true, topLevel: true}, []string{"same@origin:running"}},
		{"header-only", "", sessionSelection{statuses: "question", supplied: true, topLevel: true}, nil},
	} {
		t.Run(tt.name, func(t *testing.T) {
			var out, diagnostics strings.Builder
			a := app{io: IO{Out: &out, Err: &diagnostics}}
			// The direct HTTP target cannot enter connect's local-server path.
			if err := a.projectSessions(context.Background(), target{client: c, name: "origin"},
				&options{project: "work", remote: tt.remote}, infos, tt.selection); err != nil {
				t.Fatal(err)
			}
			assertListingRows(t, out.String(), tt.want)
			if got := diagnostics.String(); got != "ev: filtering repository repo (alias work on origin)\n" {
				t.Fatalf("diagnostics = %q", got)
			}
		})
	}
}
