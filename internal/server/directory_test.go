package server

import (
	"encoding/json"
	"net/http"
	"os"
	"path/filepath"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/nativefile"
)

func TestListFilesHTTPWatcher(t *testing.T) {
	manager, _ := newManager(t)
	cwd := t.TempDir()
	if err := os.WriteFile(filepath.Join(cwd, "note"), nil, 0o600); err != nil {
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
	s.Claim("owner")
	h := Handler(Config{Sessions: manager, Dir: t.TempDir()}, true, "")
	route := "/v1/sessions/" + s.Info().ID + "/files"
	response := get(h, route+"?path=", "watcher")
	if response.Code != http.StatusOK {
		t.Fatalf("listing: %d %s", response.Code, response.Body)
	}
	var listing nativefile.DirectoryListing
	if err := json.NewDecoder(response.Body).Decode(&listing); err != nil {
		t.Fatal(err)
	}
	if len(listing.Entries) != 1 || listing.Entries[0].Name != "note" {
		t.Fatalf("listing: %+v", listing)
	}
	for path, code := range map[string]int{
		"..":      http.StatusBadRequest,
		".git":    http.StatusBadRequest,
		"note":    http.StatusBadRequest,
		"missing": http.StatusBadRequest,
	} {
		if response := get(h, route+"?path="+path, "watcher"); response.Code != code {
			t.Fatalf("%s: %d %s", path, response.Code, response.Body)
		}
	}
	missing := "/v1/sessions/" + event.NewID() + "/files?path="
	if response := get(h, missing, "watcher"); response.Code != http.StatusNotFound {
		t.Fatalf("unknown session: %d", response.Code)
	}
	response = get(h, route+"?path=&git=defer", "watcher")
	listing = nativefile.DirectoryListing{}
	if err := json.NewDecoder(response.Body).Decode(&listing); err != nil ||
		!listing.GitDeferred || len(listing.Entries) != 1 {
		t.Fatalf("deferred listing: %+v %v", listing, err)
	}
	response = get(h, route+"/status?path=", "watcher")
	if response.Code != http.StatusOK {
		t.Fatalf("status: %d %s", response.Code, response.Body)
	}
	var status nativefile.DirectoryStatus
	if err := json.NewDecoder(response.Body).Decode(&status); err != nil ||
		status.Entries == nil {
		t.Fatalf("status: %+v %v", status, err)
	}
	for path, code := range map[string]int{"..": http.StatusBadRequest, "note": http.StatusBadRequest} {
		if response := get(h, route+"/status?path="+path, "watcher"); response.Code != code {
			t.Fatalf("status %s: %d %s", path, response.Code, response.Body)
		}
	}
}
