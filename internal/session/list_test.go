package session

import (
	"os"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func TestListFilesReadOnlyAndRemovedWorkspace(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	before := s.Info()
	got, err := s.ListFiles("", false)
	if err != nil || got.Entries == nil {
		t.Fatalf("listing: %+v %v", got, err)
	}
	if after := s.Info(); after.Controller != before.Controller {
		t.Fatal("listing changed control")
	}
	if err := os.RemoveAll(h.dir); err != nil {
		t.Fatal(err)
	}
	if _, err := s.ListFiles("", true); err == nil {
		t.Fatal("removed workspace accepted")
	}
	if _, err := s.FileStatus(""); err == nil {
		t.Fatal("removed workspace accepted for status")
	}
}
