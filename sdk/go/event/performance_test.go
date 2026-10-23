package event

import (
	"strings"
	"testing"
)

func BenchmarkTitle(b *testing.B) {
	for name, text := range map[string]string{
		"short":   "  fix\n the parser ",
		"long":    strings.Repeat("fix the parser with a surgical change\n", 2048),
		"unicode": strings.Repeat("\u2003界\t世界\n", 2048),
	} {
		b.Run(name, func(b *testing.B) {
			b.ReportAllocs()
			for b.Loop() {
				_ = Title(text)
			}
		})
	}
}

func BenchmarkFileEditValidation(b *testing.B) {
	facts := EditFacts{
		Path:       "/work/main.go",
		BeforeHash: "0123456789abcdef",
		AfterHash:  "fedcba9876543210",
	}
	b.ReportAllocs()
	for b.Loop() {
		if err := checkEdit(facts); err != nil {
			b.Fatal(err)
		}
	}
}
