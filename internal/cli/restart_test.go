package cli

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
)

// an explicit restart must not take a running turn or open shells down
// with the old server; it says what to do instead.
func TestRestartRefusesABusyServer(t *testing.T) {
	for _, tc := range []struct {
		name   string
		status string
		shells int
	}{
		{"running turn", session.StatusRunning, 0},
		{"waiting approval", session.StatusApproval, 0},
		{"waiting question", session.StatusQuestion, 0},
		{"open shells", session.StatusIdle, 2},
	} {
		t.Run(tc.name, func(t *testing.T) {
			srv := httptest.NewServer(
				http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
					switch r.URL.Path {
					case "/v1/info":
						_ = json.NewEncoder(w).
							Encode(server.Info{API: server.API, Build: "old-1-2"})
					case "/v1/sessions":
						_ = json.NewEncoder(w).Encode([]session.Info{
							{Status: tc.status, Shells: tc.shells},
						})
					default:
						http.NotFound(w, r)
					}
				}),
			)
			defer srv.Close()
			c, err := client.Remote(srv.URL, "", "test")
			if err != nil {
				t.Fatal(err)
			}
			a := app{build: "new-1-2"}
			err = a.restartServer(context.Background(), c)
			if err == nil || !strings.Contains(err.Error(), "ev restart") {
				t.Fatalf("%s: got %v, want a refusal that names ev restart", tc.name, err)
			}
		})
	}
}
