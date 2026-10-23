package term

import "testing"

func TestLineRowsCountsOnlyCompleteLines(t *testing.T) {
	for _, c := range []struct {
		text  string
		width int
		want  int
	}{
		{"unfinished", 4, 0},
		{"\n", 4, 1},
		{"\n\nunfinished", 4, 2},
		{"12345\nunfinished", 4, 2},
		{"界界界\n", 4, 2},
		{"\x1b[31mred\x1b[0m\n", 4, 1},
		{"a\nb\nc\n", 4, 3},
	} {
		if got := lineRows(c.text, c.width); got != c.want {
			t.Fatalf("lineRows(%q, %d) = %d, want %d", c.text, c.width, got, c.want)
		}
	}
}
