package session

import "testing"

func TestBoundedCompanionTextPrefix(t *testing.T) {
	for _, tc := range []struct {
		text string
		n    int
		want string
	}{
		{"hello", 3, "hel"},
		{"界面", 3, "界"},
		{"界面", 4, "界"},
		{"a\xffbcdef", 5, "a"},
		{"\xff\xfe", 2, "\xff\xfe"},
		{"a\ufffd界suffix", 5, "a\ufffd"},
		{"abcdef", 0, ""},
	} {
		if got := boundedCompanionText(tc.text, tc.n); got != tc.want {
			t.Errorf("bounded(%q,%d)=%q, want %q", tc.text, tc.n, got, tc.want)
		}
	}
}
