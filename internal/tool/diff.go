package tool

import (
	"slices"
	"strings"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/event"
)

const (
	// maxEdits bounds the edit distance the diff searches for; a change
	// with more edits in its middle shows that middle as removed, then
	// added. The search keeps about maxEdits squared integers.
	maxEdits = 1000
	// diffContext is the unchanged lines shown around each change.
	diffContext = 3
	// maxDiffLines bounds the lines of the hunks a diff fact keeps.
	maxDiffLines = 500
	// maxDiffLineBytes bounds one line of a diff fact.
	maxDiffLineBytes = 1000
	// maxSectionBytes bounds the section line of a hunk.
	maxSectionBytes = 80
)

// Edit script operations, one per line of the two versions.
const (
	same   = '='
	remove = '-'
	add    = '+'
)

// editScript returns the operations that turn before into after, one per
// line: same, remove, or add. Common head and tail lines are skipped
// first, so a small edit of a large file is cheap.
func editScript(before, after []string) []byte {
	head := 0
	for head < len(before) && head < len(after) && before[head] == after[head] {
		head++
	}
	tail := 0
	for tail < len(before)-head && tail < len(after)-head &&
		before[len(before)-1-tail] == after[len(after)-1-tail] {
		tail++
	}
	script := make([]byte, 0, len(before)+len(after)-head-tail)
	for range head {
		script = append(script, same)
	}
	script = append(script, middle(before[head:len(before)-tail], after[head:len(after)-tail])...)
	for range tail {
		script = append(script, same)
	}
	return script
}

// middle returns the shortest edit script from a to b (Myers' greedy
// algorithm), or removes all of a and adds all of b when the script needs
// more than maxEdits edits.
func middle(a, b []string) []byte {
	if len(a) == 0 || len(b) == 0 {
		return replace(len(a), len(b))
	}
	limit := min(len(a)+len(b), maxEdits)
	offset := limit + 1
	v := make([]int, 2*offset+1)
	// trace[d] keeps v for diagonals -d..d after d edits.
	var trace [][]int
	for d := 0; d <= limit; d++ {
		if furthest(a, b, v[offset-d-1:offset+d+2], d) {
			return backtrack(trace, len(a), len(b), d)
		}
		trace = append(trace, append([]int(nil), v[offset-d:offset+d+1]...))
	}
	return replace(len(a), len(b))
}

// furthest extends each diagonal k from -d to d as far as d edits reach,
// keeping how far in a it got in v[k+d+1], and reports whether one
// reached the end of both.
func furthest(a, b []string, v []int, d int) bool {
	for k := -d; k <= d; k += 2 {
		i := k + d + 1
		x := v[i+1]
		if k != -d && (k == d || v[i-1] >= v[i+1]) {
			x = v[i-1] + 1
		}
		x, y := slide(a, b, x, x-k)
		v[i] = x
		if x >= len(a) && y >= len(b) {
			return true
		}
	}
	return false
}

// slide follows equal lines of a and b from x and y.
func slide(a, b []string, x, y int) (int, int) {
	for x < len(a) && y < len(b) && a[x] == b[y] {
		x, y = x+1, y+1
	}
	return x, y
}

// replace is the script that removes n lines and adds m.
func replace(n, m int) []byte {
	return append([]byte(strings.Repeat(string(remove), n)), strings.Repeat(string(add), m)...)
}

// backtrack walks the trace back from the end, d edits away from the
// start, and returns the script in order.
func backtrack(trace [][]int, x, y, d int) []byte {
	var script []byte
	for ; d > 0; d-- {
		prev := trace[d-1]
		at := func(k int) int { return prev[k+d-1] }
		k := x - y
		prevK := k - 1
		if k == -d || (k != d && at(k-1) < at(k+1)) {
			prevK = k + 1
		}
		prevX := at(prevK)
		snake := min(x-prevX, y-(prevX-prevK))
		script = append(script, strings.Repeat(string(same), snake)...)
		if x-snake == prevX {
			script = append(script, add)
		} else {
			script = append(script, remove)
		}
		x, y = prevX, prevX-prevK
	}
	script = append(script, strings.Repeat(string(same), x)...)
	slices.Reverse(script)
	return script
}

// changes counts the lines a script adds and removes.
func changes(script []byte) (added, removed int) {
	for _, op := range script {
		switch op {
		case add:
			added++
		case remove:
			removed++
		}
	}
	return added, removed
}

// span is a range of a script, from index start to end.
type span struct{ start, end int }

// hunkSpans groups the changes of a script with their context: changes
// closer than twice the context share a hunk.
func hunkSpans(script []byte) []span {
	var spans []span
	for i, op := range script {
		if op == same {
			continue
		}
		start, end := max(i-diffContext, 0), min(i+1+diffContext, len(script))
		if n := len(spans); n > 0 && start <= spans[n-1].end {
			spans[n-1].end = end
			continue
		}
		spans = append(spans, span{start, end})
	}
	return spans
}

// diffFacts describes the change from before to after as unified hunks,
// numbered as the lines of each version, keeping at most maxDiffLines.
func diffFacts(path string, before, after []string, script []byte) *event.DiffFacts {
	d := differ{before: before, after: after, script: script, room: maxDiffLines}
	facts := &event.DiffFacts{Path: path, Hunks: []event.Hunk{}}
	for _, s := range hunkSpans(script) {
		if hunk := d.hunk(s); len(hunk.Lines) > 0 {
			facts.Hunks = append(facts.Hunks, hunk)
		}
	}
	facts.More = d.more
	return facts
}

// differ builds the hunks of a script in order.
type differ struct {
	before, after []string
	script        []byte
	// at is the script index that old and new lines precede.
	at, old, new int
	// room is the lines left to keep, more the lines left out.
	room, more int
}

// advance moves to script index to.
func (d *differ) advance(to int) {
	for ; d.at < to; d.at++ {
		if d.script[d.at] != add {
			d.old++
		}
		if d.script[d.at] != remove {
			d.new++
		}
	}
}

// hunk is the hunk of span s.
func (d *differ) hunk(s span) event.Hunk {
	d.advance(s.start)
	hunk := event.Hunk{OldStart: d.old, NewStart: d.new, Section: section(d.before, d.old)}
	o, n := d.old, d.new
	for _, op := range d.script[s.start:s.end] {
		var line string
		prefix := " "
		switch op {
		case same:
			line, o, n = d.before[o], o+1, n+1
		case remove:
			line, prefix, o = d.before[o], "-", o+1
		default:
			line, prefix, n = d.after[n], "+", n+1
		}
		if d.room == 0 {
			d.more++
			continue
		}
		d.room--
		hunk.Lines = append(
			hunk.Lines,
			prefix+cut(strings.TrimRight(line, "\r\n"), maxDiffLineBytes-1),
		)
	}
	hunk.OldLines, hunk.NewLines = o-d.old, n-d.new
	// a range of lines starts at its first; an empty one at the line
	// before it, as in a unified diff.
	hunk.OldStart += min(hunk.OldLines, 1)
	hunk.NewStart += min(hunk.NewLines, 1)
	return hunk
}

// cut cuts text to at most limit bytes, at a rune boundary.
func cut(text string, limit int) string {
	if len(text) <= limit {
		return text
	}
	for limit > 0 && !utf8.RuneStart(text[limit]) {
		limit--
	}
	return text[:limit]
}

// section is the nearest line above line index at that starts at the
// margin with a letter, an underscore, or a dollar sign, as git finds a
// hunk's function: often the signature of the function the hunk is in.
func section(lines []string, at int) string {
	for i := min(at, len(lines)) - 1; i >= 0; i-- {
		if atMargin(lines[i]) {
			return cut(strings.TrimRight(lines[i], " \t\r\n"), maxSectionBytes)
		}
	}
	return ""
}

func atMargin(line string) bool {
	if line == "" {
		return false
	}
	c := line[0]
	return c == '_' || c == '$' || c >= 'a' && c <= 'z' || c >= 'A' && c <= 'Z'
}
