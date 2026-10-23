package tool

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func BenchmarkGrepSparse(b *testing.B) {
	for _, lines := range []int{16, 8192} {
		b.Run(fmt.Sprint(lines), func(b *testing.B) {
			var content strings.Builder
			for i := range lines {
				fmt.Fprintf(
					&content,
					"line %d: ordinary content in a source file without a match\n",
					i,
				)
			}
			content.WriteString("needle at the final line\n")
			root := b.TempDir()
			if err := os.WriteFile(
				filepath.Join(root, "source.txt"),
				[]byte(content.String()),
				0o600,
			); err != nil {
				b.Fatal(err)
			}
			b.ReportAllocs()
			b.ResetTimer()
			for b.Loop() {
				_, facts, err := grep(context.Background(), root, "needle", "", 200)
				if err != nil || facts.Search.Matches != 1 {
					b.Fatalf("matches: %+v: %v", facts, err)
				}
			}
		})
	}
}
