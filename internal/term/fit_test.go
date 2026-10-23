package term

import (
	"math/rand/v2"
	"strings"
	"testing"

	"github.com/rivo/uniseg"
)

func TestFitMatchesRuneTruncation(t *testing.T) {
	check := func(text string, width int) {
		t.Helper()
		runes := []rune(text)
		for uniseg.StringWidth(string(runes)) > width-1 && len(runes) > 0 {
			runes = runes[:len(runes)-1]
		}
		if got, want := fit(text, width), string(runes); got != want {
			t.Fatalf("fit(%q, %d) = %q, want %q", text, width, got, want)
		}
	}
	for _, text := range []string{"", "ascii words", strings.Repeat("x", 1000), "\t\n\r", "\x1b[31mred", "界e\u0301", "👩\u200d💻", "\xff\xfe"} {
		for _, width := range []int{0, 1, 2, 8, 80} {
			check(text, width)
		}
	}
	random := rand.New(rand.NewPCG(3, 4))
	alphabet := []string{"a", "z", " ", "!", "界", "e\u0301", "\xff", "\t", "\x1b", "\u200d"}
	for range 500 {
		var text strings.Builder
		for range random.IntN(60) {
			text.WriteString(alphabet[random.IntN(len(alphabet))])
		}
		check(text.String(), random.IntN(40))
	}
}
