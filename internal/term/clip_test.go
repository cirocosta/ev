package term

import (
	"math/rand/v2"
	"strings"
	"testing"
)

func TestClipMatchesRunePrefix(t *testing.T) {
	check := func(text string, n int) {
		t.Helper()
		want := text
		if runes := []rune(text); len(runes) > n {
			want = string(runes[:n]) + "..."
		}
		if got := clip(text, n); got != want {
			t.Fatalf("clip(%q, %d) = %q, want %q", text, n, got, want)
		}
	}
	for _, text := range []string{"", "abc", "界e\u0301", "\xffa\xfeb", strings.Repeat("界", 1000)} {
		for _, n := range []int{0, 1, 2, 3, 200} {
			check(text, n)
		}
	}
	random := rand.New(rand.NewPCG(5, 6))
	alphabet := []string{"a", "界", "\u0301", "\xff", "\xfe", "\t", "\n"}
	for range 500 {
		var text strings.Builder
		for range random.IntN(80) {
			text.WriteString(alphabet[random.IntN(len(alphabet))])
		}
		check(text.String(), random.IntN(80))
	}
}
