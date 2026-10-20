package cli

import (
	"encoding/json"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
)

func viewApp(t *testing.T, handler http.HandlerFunc) (*app, string) {
	t.Helper()
	state, err := os.MkdirTemp("/tmp", "ev-view-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(state) })
	a := &app{
		io:       IO{Out: io.Discard, Err: io.Discard},
		build:    "test",
		clientID: event.NewID(),
		paths: paths{
			State:     state,
			ConfigDir: filepath.Join(state, "home"),
			CodexHome: filepath.Join(state, "codex"),
		},
	}
	listener, err := net.Listen("unix", a.paths.socket())
	if err != nil {
		t.Fatal(err)
	}
	srv := httptest.NewUnstartedServer(
		http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.URL.Path == "/v1/info" {
				_ = json.NewEncoder(w).Encode(server.Info{API: server.API, Build: a.build})
				return
			}
			handler(w, r)
		}),
	)
	srv.Listener = listener
	srv.Start()
	t.Cleanup(srv.Close)

	bin := t.TempDir()
	script := "#!/bin/sh\nprintf '%s\\n' \"$@\" \"$EV_STATE\" \"$EV_HOME\" \"$CODEX_HOME\" > \"$EV_VIEW_TEST_OUTPUT\"\n"
	if err := os.WriteFile(filepath.Join(bin, viewerName), []byte(script), 0o700); err != nil {
		t.Fatal(err)
	}
	output := filepath.Join(state, "viewer-args")
	t.Setenv("PATH", bin+string(os.PathListSeparator)+os.Getenv("PATH"))
	t.Setenv("EV_VIEW_TEST_OUTPUT", output)
	// the viewer must receive the client's normalized paths, not these values.
	t.Setenv("EV_STATE", "relative-state")
	t.Setenv("EV_HOME", "relative-home")
	t.Setenv("CODEX_HOME", "relative-codex")
	return a, output
}

func viewerOutput(t *testing.T, path string) []string {
	t.Helper()
	deadline := time.Now().Add(5 * time.Second)
	for time.Now().Before(deadline) {
		data, err := os.ReadFile(path)
		if err == nil && strings.Count(string(data), "\n") >= 6 {
			return strings.Split(strings.TrimSuffix(string(data), "\n"), "\n")
		}
		time.Sleep(10 * time.Millisecond)
	}
	t.Fatal("the detached viewer did not record its arguments")
	return nil
}

func TestViewDirectoryCreatesFreshLocalSessions(t *testing.T) {
	requests := make(chan server.CreateRequest, 2)
	a, output := viewApp(t, func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodPost || r.URL.Path != "/v1/sessions" {
			t.Errorf("unexpected request: %s %s", r.Method, r.URL.Path)
			http.Error(w, "unexpected request", http.StatusBadRequest)
			return
		}
		var request server.CreateRequest
		if err := json.NewDecoder(r.Body).Decode(&request); err != nil {
			t.Error(err)
		}
		requests <- request
		_ = json.NewEncoder(w).Encode(session.Info{ID: request.ID, Cwd: request.Cwd})
	})
	cwd := t.TempDir()
	var previous string
	for range 2 {
		if err := a.view(t.Context(), []string{cwd}); err != nil {
			t.Fatal(err)
		}
		request := <-requests
		if !event.ValidID(request.ID) || request.ID == previous || request.Cwd != cwd {
			t.Fatalf("not a fresh directory session: %+v", request)
		}
		if !slices.Contains(request.Env, "EV_STATE=relative-state") {
			t.Fatal("session did not capture the invoking shell's environment")
		}
		if request.Model != "" || request.Provider != "" || request.Permissions != "" {
			t.Fatal("directory launch overrode server defaults")
		}
		want := []string{
			"open",
			"--local",
			request.ID,
			a.paths.State,
			a.paths.ConfigDir,
			a.paths.CodexHome,
		}
		if got := viewerOutput(t, output); !slices.Equal(got, want) {
			t.Fatalf("viewer context = %q, want %q", got, want)
		}
		previous = request.ID
		if err := os.Remove(output); err != nil {
			t.Fatal(err)
		}
	}
}

func TestViewDirectoryResume(t *testing.T) {
	cwd, other := t.TempDir(), t.TempDir()
	alias := filepath.Join(t.TempDir(), "alias")
	if err := os.Symlink(cwd, alias); err != nil {
		t.Fatal(err)
	}
	for _, tc := range []struct {
		name, directory, ref, wantError string
		infos                           []session.Info
	}{
		{"full id", cwd, parentID, "", []session.Info{{ID: parentID, Cwd: cwd}}},
		{"unique prefix and symlink", alias, parentID[:8], "", []session.Info{{ID: parentID, Cwd: cwd}}},
		{"wrong directory", other, parentID, "directory", []session.Info{{ID: parentID, Cwd: cwd}}},
		{"missing", cwd, parentID, "no session", nil},
		{"ambiguous", cwd, "4f", "matches 2 sessions", []session.Info{
			{ID: parentID, Cwd: cwd}, {ID: "4f000000000000000000000000000000", Cwd: cwd},
		}},
		{"missing recorded directory", cwd, parentID, "directory", []session.Info{{ID: parentID, Cwd: filepath.Join(other, "gone")}}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			a, output := viewApp(t, func(w http.ResponseWriter, r *http.Request) {
				if r.Method != http.MethodGet || r.URL.Path != "/v1/sessions" {
					t.Errorf("resume must only list local sessions: %s %s", r.Method, r.URL.Path)
					http.Error(w, "unexpected request", http.StatusBadRequest)
					return
				}
				_ = json.NewEncoder(w).Encode(tc.infos)
			})
			err := a.view(t.Context(), []string{tc.directory, "--resume", tc.ref})
			if tc.wantError != "" {
				if err == nil || !strings.Contains(err.Error(), tc.wantError) {
					t.Fatalf("got %v, want error containing %q", err, tc.wantError)
				}
				if _, err := os.Stat(output); !os.IsNotExist(err) {
					t.Fatal("failed resume launched the viewer")
				}
				return
			}
			if err != nil {
				t.Fatal(err)
			}
			if got := viewerOutput(
				t,
				output,
			); !slices.Equal(
				got[:3],
				[]string{"open", "--local", parentID},
			) {
				t.Fatalf("resume opened %q", got)
			}
		})
	}
}

func TestViewDirectoryRejectsInvalidArgumentsBeforeConnecting(t *testing.T) {
	a := app{io: IO{Err: io.Discard}}
	file := filepath.Join(t.TempDir(), "file")
	if err := os.WriteFile(file, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	for _, args := range [][]string{
		{file},
		{file + "-missing"},
		{"--resume", parentID},
		{".", "--resume", ""},
		{".", "--resume", "last"},
		{".", "--resume", "ABC"},
		{".", "--resume", strings.Repeat("a", 33)},
		{".", "extra"},
		{".", "--remote", "xps"},
	} {
		t.Run(strings.Join(args, " "), func(t *testing.T) {
			// paths is empty: a network attempt here would try to spawn the test executable.
			if _, err := a.parseViewDirectory(args); err == nil {
				t.Fatal("accepted invalid directory launch")
			}
		})
	}
}

func TestViewDirectoryDispatch(t *testing.T) {
	a := app{io: IO{Err: io.Discard}}
	for _, args := range [][]string{nil, {"open", "abc"}, {"settings"}, {"sessions"}, {"dump", "file"}, {"perf"}} {
		if launch, err := a.parseViewDirectory(args); err != nil || launch != nil {
			t.Fatalf("viewer command %q parsed as directory: %+v, %v", args, launch, err)
		}
	}
	cwd, err := os.Getwd()
	if err != nil {
		t.Fatal(err)
	}
	for _, args := range [][]string{{"."}, {"--", "."}, {".", "--resume=" + parentID}} {
		launch, err := a.parseViewDirectory(args)
		if err != nil || launch.cwd != cwd {
			t.Fatalf("directory launch %q: %+v, %v", args, launch, err)
		}
	}
}

func TestViewDirectoryLostResponseReportsRecovery(t *testing.T) {
	for _, name := range []string{"plain", "$HOME", "$(printf expanded)", "`printf expanded`", "quote's"} {
		t.Run(name, func(t *testing.T) {
			ids := make(chan string, 1)
			a, output := viewApp(t, func(w http.ResponseWriter, r *http.Request) {
				var request server.CreateRequest
				if err := json.NewDecoder(r.Body).Decode(&request); err != nil {
					t.Error(err)
				}
				ids <- request.ID
				conn, _, err := w.(http.Hijacker).Hijack()
				if err != nil {
					t.Error(err)
					return
				}
				_ = conn.Close()
			})
			cwd := filepath.Join(t.TempDir(), name)
			if err := os.Mkdir(cwd, 0o700); err != nil {
				t.Fatal(err)
			}
			err := a.view(t.Context(), []string{cwd})
			id := <-ids
			if !event.ValidID(id) || err == nil || !strings.Contains(err.Error(), "--resume "+id) ||
				!strings.Contains(
					err.Error(),
					cwd,
				) || !strings.Contains(err.Error(), "check ev sessions") {
				t.Fatalf(
					"lost response did not preserve recovery details: id %q, error %v",
					id,
					err,
				)
			}
			if strings.Contains(err.Error(), "ev view \"") {
				t.Fatalf("recovery hint interpolates a directory into a shell command: %v", err)
			}
			if _, err := os.Stat(output); !os.IsNotExist(err) {
				t.Fatal("unconfirmed create launched the viewer")
			}
		})
	}
}
