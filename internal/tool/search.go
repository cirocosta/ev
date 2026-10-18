package tool

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"unicode/utf8"
)

const (
	defaultMatches = 200
	maxLineText    = 300
	maxSearchBytes = 4 << 20
)

// skipped are directories that searches never enter.
var skipped = map[string]bool{".git": true, "node_modules": true, ".agi.local": true}

var errLimit = errors.New("limit reached")

func (f files) glob() Tool {
	return Tool{
		Spec: spec("glob_files",
			"List files whose path matches a glob. * and ? match within one path "+
				"segment, ** matches any number of segments. A pattern without / "+
				"matches file names. Paths are relative to path (default: session dir).",
			`{"pattern":{"type":"string"},"path":{"type":"string"},`+
				`"limit":{"type":"integer","minimum":1}}`,
			"pattern"),
		Run: func(ctx context.Context, args json.RawMessage) (string, error) {
			var a struct {
				Pattern string `json:"pattern"`
				Path    string `json:"path"`
				Limit   int    `json:"limit"`
			}
			if err := decode(args, &a); err != nil {
				return "", err
			}
			matcher, err := globMatcher(a.Pattern)
			if err != nil {
				return "", err
			}
			var out []string
			err = walk(ctx, Resolve(f.dir, a.Path), func(rel, _ string) error {
				if matcher(rel) {
					out = append(out, rel)
				}
				return limit(len(out), a.Limit)
			})
			return results(out, err)
		},
	}
}

func (f files) grep() Tool {
	return Tool{
		Spec: spec("grep_files",
			"Search file contents with a regular expression (Go RE2 syntax). "+
				"include restricts file names with a glob. Results are path:line: text.",
			`{"query":{"type":"string"},"path":{"type":"string"},"include":{"type":"string"},`+
				`"limit":{"type":"integer","minimum":1}}`,
			"query"),
		Run: func(ctx context.Context, args json.RawMessage) (string, error) {
			var a struct {
				Query   string `json:"query"`
				Path    string `json:"path"`
				Include string `json:"include"`
				Limit   int    `json:"limit"`
			}
			if err := decode(args, &a); err != nil {
				return "", err
			}
			return grep(ctx, Resolve(f.dir, a.Path), a.Query, a.Include, a.Limit)
		},
	}
}

func grep(ctx context.Context, root, query, include string, most int) (string, error) {
	pattern, err := regexp.Compile(query)
	if err != nil {
		return "", err
	}
	included := func(string) bool { return true }
	if include != "" {
		if included, err = globMatcher(include); err != nil {
			return "", err
		}
	}
	if most <= 0 {
		most = defaultMatches
	}
	var out []string
	err = walk(ctx, root, func(rel, path string) error {
		if !included(rel) {
			return nil
		}
		out = append(out, grepFile(path, rel, pattern)...)
		return limit(len(out), most)
	})
	if len(out) > most {
		out = out[:most]
	}
	return results(out, err)
}

func grepFile(path, rel string, pattern *regexp.Regexp) []string {
	file, err := os.Open(path)
	if err != nil {
		return nil
	}
	defer func() { _ = file.Close() }()
	if info, err := file.Stat(); err != nil || info.Size() > maxSearchBytes {
		return nil
	}
	var out []string
	scanner := bufio.NewScanner(file)
	scanner.Buffer(nil, maxSearchBytes)
	for line := 1; scanner.Scan(); line++ {
		text := scanner.Text()
		if strings.IndexByte(text, 0) >= 0 {
			return nil
		}
		if pattern.MatchString(text) {
			out = append(out, fmt.Sprintf("%s:%d: %s", rel, line, clip(text)))
		}
	}
	return out
}

// walk calls visit for each regular file under root with its path relative
// to root, skipping well-known directories that are never interesting.
func walk(ctx context.Context, root string, visit func(rel, path string) error) error {
	return filepath.WalkDir(root, func(path string, entry fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if ctx.Err() != nil {
			return ctx.Err()
		}
		if entry.IsDir() {
			return enter(root, path, entry)
		}
		if !entry.Type().IsRegular() {
			return nil
		}
		rel, err := filepath.Rel(root, path)
		if err != nil {
			return err
		}
		return visit(filepath.ToSlash(rel), path)
	})
}

func enter(root, path string, entry fs.DirEntry) error {
	if skipped[entry.Name()] && path != root {
		return filepath.SkipDir
	}
	return nil
}

func limit(count, most int) error {
	if most <= 0 {
		most = defaultMatches
	}
	if count >= most {
		return errLimit
	}
	return nil
}

func results(out []string, err error) (string, error) {
	if err != nil && !errors.Is(err, errLimit) {
		return "", err
	}
	if len(out) == 0 {
		return "no matches", nil
	}
	text := strings.Join(out, "\n")
	if errors.Is(err, errLimit) {
		text += "\n[limit reached; narrow the search]"
	}
	return text, nil
}

// clip cuts a long line at a rune boundary.
func clip(text string) string {
	if len(text) <= maxLineText {
		return text
	}
	end := maxLineText
	for end > 0 && !utf8.RuneStart(text[end]) {
		end--
	}
	return text[:end] + "..."
}

// globMatcher compiles a glob into a matcher of slash-separated relative
// paths. A pattern without a slash matches the base name.
func globMatcher(pattern string) (func(string) bool, error) {
	if pattern == "" {
		return nil, errors.New("empty pattern")
	}
	var expr strings.Builder
	expr.WriteString("^")
	for i := 0; i < len(pattern); i++ {
		switch {
		case strings.HasPrefix(pattern[i:], "**/"):
			expr.WriteString("(.*/)?")
			i += 2
		case strings.HasPrefix(pattern[i:], "**"):
			expr.WriteString(".*")
			i++
		case pattern[i] == '*':
			expr.WriteString("[^/]*")
		case pattern[i] == '?':
			expr.WriteString("[^/]")
		default:
			expr.WriteString(regexp.QuoteMeta(pattern[i : i+1]))
		}
	}
	expr.WriteString("$")
	re, err := regexp.Compile(expr.String())
	if err != nil {
		return nil, err
	}
	base := !strings.Contains(pattern, "/")
	return func(rel string) bool {
		if base {
			rel = filepath.Base(rel)
		}
		return re.MatchString(rel)
	}, nil
}
