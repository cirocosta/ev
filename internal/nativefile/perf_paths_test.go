package nativefile

import (
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"testing"
)

func BenchmarkGitPaths(b *testing.B) {
	for _, count := range []int{16, 4096} {
		b.Run(fmt.Sprint(count), func(b *testing.B) {
			root := b.TempDir()
			if out, err := exec.Command("git", "-C", root, "init", "-q").
				CombinedOutput(); err != nil {
				b.Fatalf("git init: %s: %v", out, err)
			}
			for i := range count {
				if err := os.WriteFile(
					filepath.Join(root, fmt.Sprintf("source-%05d.txt", i)),
					nil,
					0o600,
				); err != nil {
					b.Fatal(err)
				}
			}
			b.ReportAllocs()
			b.ResetTimer()
			for b.Loop() {
				paths, ok := gitPaths(root)
				if !ok || len(paths.Files) != count {
					b.Fatalf("paths=%d ok=%t", len(paths.Files), ok)
				}
			}
		})
	}
}
