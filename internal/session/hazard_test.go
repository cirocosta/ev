package session

import (
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"testing"
)

// TestNoProcessWideState keeps code that runs inside the server from
// changing state that every session shares.
func TestNoProcessWideState(t *testing.T) {
	banned := regexp.MustCompile(`\bos\.(Chdir|Setenv|Unsetenv|Clearenv)\(|syscall\.Umask\(`)
	root := filepath.Join("..")
	err := filepath.WalkDir(root, func(path string, entry os.DirEntry, err error) error {
		if err != nil || entry.IsDir() || !strings.HasSuffix(path, ".go") ||
			strings.HasSuffix(path, "_test.go") {
			return err
		}
		data, err := os.ReadFile(path)
		if err != nil {
			return err
		}
		if banned.Match(data) {
			t.Errorf("%s changes process-wide state", path)
		}
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
}
