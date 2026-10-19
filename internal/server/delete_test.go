package server

import (
	"net/http"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func TestDeleteEndpoint(t *testing.T) {
	m, _ := newManager(t)
	h := Handler(Config{Sessions: m, Dir: t.TempDir()}, true, "")
	id := event.NewID()
	s, err := m.Create(id, t.TempDir(), nil, event.Settings{Permissions: event.FullAccess}, nil)
	if err != nil {
		t.Fatal(err)
	}
	path := "/v1/sessions/" + id + "/delete"
	if w := post(t, h, path, DeleteRequest{}); w.Code != http.StatusBadRequest {
		t.Fatalf("live: %d %s", w.Code, w.Body)
	}
	if err := s.Close(""); err != nil {
		t.Fatal(err)
	}
	for range 2 {
		w := post(t, h, path, DeleteRequest{})
		if w.Code != http.StatusOK || w.Body.String() != "{}\n" {
			t.Fatalf("delete: %d %s", w.Code, w.Body)
		}
	}
}
