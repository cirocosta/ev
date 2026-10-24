package tool

import (
	"bytes"
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/event"
)

const (
	maxFileBytes     = 16 << 20
	defaultLineCount = 200
	maxLineCount     = 2000
)

type files struct {
	dir string
}

func (f files) read() Tool {
	return Tool{
		ReadKey: independentRead,
		Spec: spec("read_file",
			fmt.Sprintf("Read a UTF-8 text file. Lines are numbered from 1. Use start_line "+
				"and line_count (default %d, max %d) to page through long files.",
				defaultLineCount, maxLineCount),
			fmt.Sprintf(`{"path":{"type":"string"},"start_line":{"type":"integer","minimum":1},`+
				`"line_count":{"type":"integer","minimum":1,"maximum":%d}}`, maxLineCount),
			"path"),
		Run: func(ctx context.Context, args json.RawMessage) (Result, error) {
			var a struct {
				Path      string `json:"path"`
				StartLine int    `json:"start_line"`
				LineCount int    `json:"line_count"`
			}
			if err := decode(args, &a); err != nil {
				return Result{}, err
			}
			path := Resolve(f.dir, a.Path)
			text, err := readText(path)
			if err != nil {
				return Result{}, err
			}
			read := event.ReadFacts{Path: path, Start: max(a.StartLine, 1)}
			out := numberLines(text, &read, a.LineCount)
			var data json.RawMessage
			if CallFrom(ctx).Structured {
				data = readData(text, path, read)
			}
			return Result{Text: out, Data: data, Facts: &event.Facts{Read: &read}}, nil
		},
	}
}

// pathEffect describes a call by verb and the absolute path it changes.
func (f files) pathEffect(verb string) func(json.RawMessage) string {
	return func(args json.RawMessage) string {
		var a struct {
			Path string `json:"path"`
		}
		_ = json.Unmarshal(args, &a)
		return verb + " " + Resolve(f.dir, a.Path)
	}
}

// editEffect is the edit's path effect, plus the file it writes when the
// path is a symlink: an edit writes the target, which may be anywhere.
func (f files) editEffect(args json.RawMessage) string {
	effect := f.pathEffect("edit")(args)
	path := strings.TrimPrefix(effect, "edit ")
	info, err := os.Lstat(path)
	if err != nil || info.Mode()&os.ModeSymlink == 0 {
		return effect
	}
	if target, err := filepath.EvalSymlinks(path); err == nil {
		return effect + " (a link to " + target + ")"
	}
	return effect
}

func (f files) write() Tool {
	return Tool{
		Spec: spec("write_file",
			"Create or replace a file with content. Parent directories are created.",
			`{"path":{"type":"string"},"content":{"type":"string"}}`,
			"path", "content"),
		Effect: f.pathEffect("write"),
		Run: func(_ context.Context, args json.RawMessage) (Result, error) {
			var a struct {
				Path    string `json:"path"`
				Content string `json:"content"`
			}
			if err := decode(args, &a); err != nil {
				return Result{}, err
			}
			path := Resolve(f.dir, a.Path)
			// an existing file that is not text counts as empty.
			before, err := readText(path)
			created := errors.Is(err, fs.ErrNotExist)
			if err := writeFile(path, a.Content); err != nil {
				return Result{}, err
			}
			text := fmt.Sprintf("wrote %d bytes to %s", len(a.Content), path)
			facts := editFacts(path, before, a.Content, created)
			if err != nil && !created {
				// what the file held is unknown, so no diff is true.
				facts.Diff = nil
				facts.Edit.BeforeHash = ""
			}
			return Result{Text: text, Facts: facts}, nil
		},
	}
}

func (f files) edit() Tool {
	return Tool{
		Spec: spec("edit_file",
			"Replace exactly one occurrence of old_string with new_string in a file. "+
				"Read the file first; include enough context to make old_string unique.",
			`{"path":{"type":"string"},"old_string":{"type":"string"},`+
				`"new_string":{"type":"string"}}`,
			"path", "old_string", "new_string"),
		Effect: f.editEffect,
		Run: func(_ context.Context, args json.RawMessage) (Result, error) {
			var a struct {
				Path      string `json:"path"`
				OldString string `json:"old_string"`
				NewString string `json:"new_string"`
			}
			if err := decode(args, &a); err != nil {
				return Result{}, err
			}
			text, facts, err := editFile(Resolve(f.dir, a.Path), a.OldString, a.NewString)
			return Result{Text: text, Facts: facts}, err
		},
	}
}

func readText(path string) (string, error) {
	info, err := os.Stat(path)
	if err != nil {
		return "", err
	}
	if !info.Mode().IsRegular() || info.Size() > maxFileBytes {
		return "", fmt.Errorf("%s is not a regular file of at most 16 MiB", path)
	}
	data, err := os.ReadFile(path)
	if err != nil {
		return "", err
	}
	if !utf8.Valid(data) || bytes.IndexByte(data, 0) >= 0 {
		return "", fmt.Errorf("%s is not UTF-8 text", path)
	}
	return string(data), nil
}

// numberLines returns count lines of text from read.Start, numbered, and
// sets the end of the range and the total in read.
func numberLines(text string, read *event.ReadFacts, count int) string {
	if count <= 0 {
		count = defaultLineCount
	}
	count = min(count, maxLineCount)
	start := read.Start
	read.Total = strings.Count(text, "\n")
	if len(text) > 0 && text[len(text)-1] != '\n' {
		read.Total++
	}
	if start > read.Total {
		return fmt.Sprintf("[the file has %d lines]", read.Total)
	}
	end := min(start-1+count, read.Total)
	read.End = end
	var out strings.Builder
	pos := 0
	for i := 1; i < start; i++ {
		pos += strings.IndexByte(text[pos:], '\n') + 1
	}
	for i := start; i <= end; i++ {
		lineEnd := strings.IndexByte(text[pos:], '\n')
		if lineEnd < 0 {
			lineEnd = len(text) - pos
		}
		fmt.Fprintf(&out, "%d: %s\n", i, text[pos:pos+lineEnd])
		pos += lineEnd + 1
	}
	if end < read.Total {
		fmt.Fprintf(&out, "[more lines available; next start_line=%d]\n", end+1)
	}
	return out.String()
}

func editFile(path, old, replacement string) (string, *event.Facts, error) {
	if old == "" {
		return "", nil, errors.New("old_string must not be empty")
	}
	// replace the target, not the symlink used to reach it.
	target, err := filepath.EvalSymlinks(path)
	if err != nil {
		return "", nil, err
	}
	text, err := readText(target)
	if err != nil {
		return "", nil, err
	}
	switch n := strings.Count(text, old); n {
	case 0:
		return "", nil, errors.New("old_string was not found")
	case 1:
	default:
		return "", nil, fmt.Errorf("old_string occurs %d times; include more context", n)
	}
	edited := strings.Replace(text, old, replacement, 1)
	if err := writeFile(target, edited); err != nil {
		return "", nil, err
	}
	return "edited " + path, editFacts(path, text, edited, false), nil
}

// editFacts describes the change of the file at path from before to
// after: its counts and its hunks.
func editFacts(path, before, after string, created bool) *event.Facts {
	old, lines := splitLines(before), splitLines(after)
	script := editScript(old, lines)
	added, removed := changes(script)
	edit := &event.EditFacts{
		Path: path, Added: added, Removed: removed, Created: created,
		BeforeHash: Hash(before), AfterHash: Hash(after),
	}
	// the session keeps the first version only at a file's first change.
	if !created && len(before) <= event.MaxBefore {
		edit.Before = before
	}
	return &event.Facts{Edit: edit, Diff: diffFacts(path, old, lines, script)}
}

// Hash names the content of a file, to tell its versions apart.
func Hash(content string) string {
	sum := sha256.Sum256([]byte(content))
	return hex.EncodeToString(sum[:8])
}

// ReadText reads a UTF-8 text file of at most 16 MiB.
func ReadText(path string) (string, error) {
	return readText(path)
}

// Diff is the diff of a file from before to after, and the lines it adds
// and removes.
func Diff(path, before, after string) (diff *event.DiffFacts, added, removed int) {
	old, lines := splitLines(before), splitLines(after)
	script := editScript(old, lines)
	added, removed = changes(script)
	return diffFacts(path, old, lines, script), added, removed
}

// splitLines splits text after each newline; a last line without one
// counts too.
func splitLines(text string) []string {
	lines := strings.SplitAfter(text, "\n")
	if lines[len(lines)-1] == "" {
		lines = lines[:len(lines)-1]
	}
	return lines
}

// writeFile replaces path atomically, keeping the mode of an existing file.
func writeFile(path, content string) error {
	info, _ := os.Stat(path)
	mode := os.FileMode(0o644)
	if info != nil {
		mode = info.Mode().Perm()
	}
	dir := filepath.Dir(path)
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return err
	}
	var (
		temp *os.File
		err  error
	)
	// exclusive creation lets the kernel filter permissions through the umask.
	for {
		name := filepath.Join(dir, ".ev-write-"+rand.Text())
		temp, err = os.OpenFile(name, os.O_RDWR|os.O_CREATE|os.O_EXCL, mode)
		if !errors.Is(err, fs.ErrExist) {
			break
		}
	}
	if err != nil {
		return err
	}
	defer func() { _ = os.Remove(temp.Name()) }()
	_, err = temp.WriteString(content)
	// replacements retain their original permissions even under a stricter mask.
	if info != nil {
		err = errors.Join(err, temp.Chmod(mode))
	}
	err = errors.Join(err, temp.Close())
	if err != nil {
		return err
	}
	return os.Rename(temp.Name(), path)
}

// readWindow keeps original line endings and never includes lines outside the read.
func readWindow(text string, start, end int) string {
	if end < start {
		return ""
	}
	lines := splitLines(text)
	return strings.Join(lines[start-1:end], "")
}

// readData rejects obviously oversized content before allocating its JSON encoding.
func readData(text, path string, read event.ReadFacts) json.RawMessage {
	content := readWindow(text, read.Start, read.End)
	if len(content) > 1<<20 {
		return json.RawMessage(
			`{"error":"structured data exceeds 1 MiB; request a smaller window","truncated":true}`,
		)
	}
	data, _ := json.Marshal(struct {
		Content    string `json:"content"`
		Path       string `json:"path"`
		StartLine  int    `json:"start_line"`
		EndLine    int    `json:"end_line"`
		TotalLines int    `json:"total_lines"`
		Truncated  bool   `json:"truncated"`
	}{content, path, read.Start, read.End, read.Total, read.End > 0 && read.End < read.Total})
	return boundedData(data)
}
