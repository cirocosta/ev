package cli

import (
	"os"
	"path/filepath"
	"syscall"
	"testing"
	"time"
)

func TestSavedProjectRequestRejectsFIFO(t *testing.T) {
	root := t.TempDir()
	id := "0123456789abcdef0123456789abcdef"
	path := filepath.Join(root, id+".json")
	if err := syscall.Mkfifo(path, 0o600); err != nil {
		t.Fatal(err)
	}
	done := make(chan error, 1)
	go func() { _, err := loadProjectRequest(root, id, ""); done <- err }()
	select {
	case err := <-done:
		if err == nil || err.Error() != "invalid saved project request file" {
			t.Fatalf("got %v", err)
		}
	case <-time.After(time.Second):
		// release a regressed blocking open before failing the test.
		f, err := os.OpenFile(path, os.O_WRONLY|syscall.O_NONBLOCK, 0)
		if err != nil {
			t.Fatal(err)
		}
		_ = f.Close()
		result := <-done
		t.Fatalf(
			"saved-request reader blocked on FIFO until a writer connected; then returned: %v",
			result,
		)
	}
}
