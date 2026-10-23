package cli

import (
	"bytes"
	"encoding/json"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"

	"github.com/cirocosta/ev/sdk/go/api"
)

func TestClientOnlyKeepsExistingServer(t *testing.T) {
	streams, output, mutations := clientOnlyServer(t, api.API)
	if code := Run(t.Context(), []string{"sessions"}, streams, "client"); code != 0 {
		t.Errorf("compatible server rejected: exit %d: %s", code, output)
	}
	if got := mutations.Load(); got != 0 {
		t.Errorf("client without host hooks attempted %d server mutations", got)
	}
}

func TestClientOnlyRefusesIncompatibleServer(t *testing.T) {
	streams, output, mutations := clientOnlyServer(t, api.API+1)
	if code := Run(t.Context(), []string{"sessions"}, streams, "client"); code != 1 ||
		!strings.Contains(output.String(), "API") {
		t.Errorf("want API compatibility error, exit %d: %s", code, output)
	}
	if got := mutations.Load(); got != 0 {
		t.Errorf("client without host hooks attempted %d server mutations", got)
	}
}

func TestClientOnlyRefusesRestart(t *testing.T) {
	streams, output, mutations := clientOnlyServer(t, api.API)
	if code := Run(t.Context(), []string{"restart"}, streams, "client"); code != 1 ||
		!strings.Contains(output.String(), "requires the bundled ev executable") {
		t.Errorf("want missing-host error, exit %d: %s", code, output)
	}
	if got := mutations.Load(); got != 0 {
		t.Errorf("client without host hooks attempted %d server mutations", got)
	}
}

func TestClientOnlyRefusesStartup(t *testing.T) {
	streams, output, env := hostStreams(t)
	env["EV_STATE"] = clientOnlyState(t)
	// block process launch even if the missing-host guard regresses.
	if err := os.Mkdir(filepath.Join(env["EV_STATE"], "server.log"), 0o700); err != nil {
		t.Fatal(err)
	}
	if code := Run(t.Context(), []string{"sessions"}, streams, "client"); code != 1 ||
		!strings.Contains(output.String(), "requires the bundled ev executable") {
		t.Fatalf("want missing-host error before launch, exit %d: %s", code, output)
	}
}

func clientOnlyServer(t *testing.T, version int) (IO, *bytes.Buffer, *atomic.Int32) {
	t.Helper()
	state := clientOnlyState(t)
	listener, err := net.Listen("unix", filepath.Join(state, "ev.sock"))
	if err != nil {
		t.Fatal(err)
	}
	mutations := &atomic.Int32{}
	server := httptest.NewUnstartedServer(
		http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.Method != http.MethodGet {
				mutations.Add(1)
				http.Error(w, "unexpected server mutation", http.StatusForbidden)
				return
			}
			switch r.URL.Path {
			case "/v1/info":
				_ = json.NewEncoder(w).Encode(api.Info{API: version, Build: "bundled-1-2"})
			case "/v1/sessions":
				_, _ = w.Write([]byte("[]"))
			default:
				http.NotFound(w, r)
			}
		}),
	)
	_ = server.Listener.Close()
	server.Listener = listener
	server.Start()
	t.Cleanup(server.Close)
	output := &bytes.Buffer{}
	return IO{Out: output, Err: output, Getenv: func(key string) string {
		if key == "EV_STATE" || key == "EV_HOME" || key == "CODEX_HOME" {
			return state
		}
		return ""
	}}, output, mutations
}

func clientOnlyState(t *testing.T) string {
	t.Helper()
	// keep Unix socket paths short on macOS too.
	state, err := os.MkdirTemp("/tmp", "ev-client-")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(state) })
	return state
}
