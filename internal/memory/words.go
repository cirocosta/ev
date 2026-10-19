package memory

import (
	"slices"
	"strings"
	"unicode"
	"unicode/utf8"
)

// stopWords carry no meaning for matching facts to a request.
var stopWords = map[string]bool{}

func init() {
	for _, w := range strings.Fields(`the and for that this with from are was were has have had
		not but its into than then them they you your our out use used uses can could
		should would will when what which where who how all any each per via also only
		just more most some such very before after over under about make sure there here
		one two does did done been being let lets get got need needs like it's don't`) {
		stopWords[w] = true
	}
}

// words returns the distinct words of text that matter for matching:
// lower case, at least three characters, without stop words, and with
// a plural s removed.
func words(text string) []string {
	var out []string
	var buf [maxWord]byte
	for i := 0; i < len(text); {
		var w []byte
		if w, i = nextWord(text, i, &buf); w != nil && !slices.Contains(out, string(w)) {
			out = append(out, string(w))
		}
	}
	return out
}

// maxWord bounds the words that matching compares; longer ones, such as
// hashes, never match.
const maxWord = 48

// nextWord returns the first word of text[i:], normalized in buf, or nil
// when that word does not matter for matching, and where the scan goes
// on. It never allocates for ASCII text.
func nextWord(text string, i int, buf *[maxWord]byte) ([]byte, int) {
	start := skip(text, i, false)
	i = skip(text, start, true)
	raw := text[start:i]
	if len(raw) < 3 || len(raw) > maxWord {
		return nil, i
	}
	w := lower(raw, buf)
	if len(w) > 4 && w[len(w)-1] == 's' && w[len(w)-2] != 's' {
		w = w[:len(w)-1]
	}
	if len(w) < 3 || stopWords[string(w)] {
		return nil, i
	}
	return w, i
}

// skip returns where the runs of word runes, or of other runes, that
// start at text[i] end.
func skip(text string, i int, inWord bool) int {
	for i < len(text) {
		ok, size := wordRune(text, i)
		if ok != inWord {
			break
		}
		i += size
	}
	return i
}

// lower writes w in lower case into buf.
func lower(w string, buf *[maxWord]byte) []byte {
	out := buf[:0]
	for j := 0; j < len(w); j++ {
		c := w[j]
		if c >= utf8.RuneSelf {
			return append(buf[:0], strings.ToLower(w)...)
		}
		if 'A' <= c && c <= 'Z' {
			c += 'a' - 'A'
		}
		out = append(out, c)
	}
	return out
}

// wordRune reports whether the rune at text[i] belongs to a word, and
// its size.
func wordRune(text string, i int) (bool, int) {
	if c := text[i]; c < utf8.RuneSelf {
		return 'a' <= c && c <= 'z' || 'A' <= c && c <= 'Z' || '0' <= c && c <= '9' || c == '_', 1
	}
	r, size := utf8.DecodeRuneInString(text[i:])
	return unicode.IsLetter(r) || unicode.IsDigit(r), size
}

// overlap counts the words of a that b holds.
func overlap(a []string, b map[string]bool) int {
	n := 0
	for _, w := range a {
		if b[w] {
			n++
		}
	}
	return n
}

func wordSet(ws []string) map[string]bool {
	set := make(map[string]bool, len(ws))
	for _, w := range ws {
		set[w] = true
	}
	return set
}

// similar reports whether two facts say much the same: the same words,
// or most of their words shared (Jaccard index of at least 0.6).
func similar(a, b string) bool {
	wa, wb := words(a), words(b)
	if len(wa) == 0 || len(wb) == 0 {
		return strings.EqualFold(strings.TrimSpace(a), strings.TrimSpace(b))
	}
	shared := overlap(wa, wordSet(wb))
	union := len(wa) + len(wb) - shared
	return shared*10 >= union*6
}
