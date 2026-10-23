package voice

import (
	"fmt"
	"strings"
	"testing"
)

func TestEscapeFieldMatchesBoundedRuneProjection(t *testing.T) {
	for _, count := range []int{0, 1, 817, 1024, 1365, 4093, 4096, 4097, 10000} {
		for _, value := range []string{"a", "&", "<>", "日本語", "a&<é>😀", "\xff\xfe&"} {
			text := strings.Repeat(value, count)
			for _, tail := range []bool{false, true} {
				t.Run(fmt.Sprintf("%q/%d/tail=%t", value, count, tail), func(t *testing.T) {
					got, want := escapeField(text, tail), referenceEscapedField(text, tail)
					if got != want {
						t.Fatalf("escaped projection mismatch: got %q, want %q", got, want)
					}
					if len(got) > 4096 {
						t.Fatalf("escaped field has %d bytes", len(got))
					}
				})
			}
		}
	}
}

// the reference projects all runes first, independently of byte boundaries.
func referenceEscapedField(s string, tail bool) string {
	if value := escape.Replace(s); len(value) <= 4096 {
		return value
	}
	runes := []rune(s)
	used, count := 0, 0
	for count < len(runes) {
		index := count
		if tail {
			index = len(runes) - 1 - count
		}
		n := len(escape.Replace(string(runes[index])))
		if used+n > 4093 {
			break
		}
		used += n
		count++
	}
	if tail {
		return "..." + escape.Replace(string(runes[len(runes)-count:]))
	}
	return escape.Replace(string(runes[:count])) + "..."
}
