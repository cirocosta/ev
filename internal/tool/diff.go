package tool

// maxDiffCells bounds the work of counting changed lines exactly; a larger
// change counts every line in its middle as changed.
const maxDiffCells = 4 << 20

// lineChanges counts the lines added and removed between two versions of
// a file: lines outside the longest common subsequence. Common head and
// tail lines are skipped first, so a small edit of a large file is cheap.
func lineChanges(before, after []string) (added, removed int) {
	for len(before) > 0 && len(after) > 0 && before[0] == after[0] {
		before, after = before[1:], after[1:]
	}
	for len(before) > 0 && len(after) > 0 &&
		before[len(before)-1] == after[len(after)-1] {
		before, after = before[:len(before)-1], after[:len(after)-1]
	}
	if len(before)*len(after) > maxDiffCells {
		return len(after), len(before)
	}
	common := lcs(before, after)
	return len(after) - common, len(before) - common
}

// lcs returns the length of the longest common subsequence of a and b,
// keeping one row of the table.
func lcs(a, b []string) int {
	row := make([]int, len(b)+1)
	for _, x := range a {
		diagonal := 0
		for j, y := range b {
			above := row[j+1]
			switch {
			case x == y:
				row[j+1] = diagonal + 1
			case row[j] > above:
				row[j+1] = row[j]
			}
			diagonal = above
		}
	}
	return row[len(b)]
}
