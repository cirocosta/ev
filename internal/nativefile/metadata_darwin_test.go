package nativefile

import (
	"os/exec"
	"os/user"
	"path/filepath"
	"testing"
)

func TestRejectDarwinACL(t *testing.T) {
	dir, h, _ := fixture(t, "old")
	current, err := user.Current()
	if err != nil {
		t.Fatal(err)
	}
	cmd := exec.Command("chmod", "+a", current.Username+" allow read", filepath.Join(dir, "note"))
	if output, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("add ACL: %v: %s", err, output)
	}
	if _, err := h.Read(); err == nil {
		t.Fatal("ACL accepted and would be discarded")
	}
}
