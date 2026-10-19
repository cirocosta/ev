package server

import (
	"context"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/memory"
)

// TestSyncPullsProjectsThatDiffer pulls a peer's project facts once, and
// asks for nothing more while the digests agree.
func TestSyncPullsProjectsThatDiffer(t *testing.T) {
	peerHandler, peer := newMemoryHandler(t)
	if _, err := peer.Add(memory.Draft{
		Level: event.LevelProject, Scope: "github.com/c/ev",
		Text: "Lint needs golangci-lint v2.",
	}, event.FactSource{}, false); err != nil {
		t.Fatal(err)
	}
	versions := 0
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/v1/memory/versions" {
			versions++
		}
		peerHandler.ServeHTTP(w, r)
	}))
	defer server.Close()
	_, local := newMemoryHandler(t)
	sync := &memorySync{
		store: local, client: server.Client(),
		peers: func(context.Context) ([]Machine, error) {
			return []Machine{{Name: "me", Self: true}, {Name: "xps", URL: server.URL}}, nil
		},
		report: func(err error) { t.Error(err) },
	}
	// a version this server refuses, as from an older server, keeps the
	// digests apart; the project is not fetched again until the peer's
	// versions change.
	if _, err := peer.Put(event.Version{Fact: event.Fact{
		ID: "m0123456789", Level: event.LevelProject, Scope: "github.com/c/ev",
		Text: strings.Repeat("too long ", 50), Updated: time.Now(),
	}, Change: event.ChangeAdd}); err != nil {
		t.Fatal(err)
	}
	sync.once(t.Context())
	sync.once(t.Context())
	if got := local.Facts(event.LevelProject, "github.com/c/ev", false); len(got) != 1 {
		t.Fatalf("local holds %+v", got)
	}
	if versions != 1 {
		t.Fatalf("asked for versions %d times, want 1", versions)
	}
}
