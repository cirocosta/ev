package tool

import (
	"bufio"
	"bytes"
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

	"github.com/cirocosta/ev/internal/event"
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
		ReadKey: independentRead,
		Spec: spec("glob_files",
			"List files whose path matches a glob. * and ? match within one path "+
				"segment, ** matches any number of segments. A pattern without / "+
				"matches file names. Paths are relative to path (default: session dir).",
			`{"pattern":{"type":"string"},"path":{"type":"string"},`+
				`"limit":{"type":"integer","minimum":1}}`,
			"pattern"),
		Run: func(ctx context.Context, args json.RawMessage) (Result, error) {
			var a struct {
				Pattern string `json:"pattern"`
				Path    string `json:"path"`
				Limit   int    `json:"limit"`
			}
			if err := decode(args, &a); err != nil {
				return Result{}, err
			}
			matcher, err := globMatcher(a.Pattern)
			if err != nil {
				return Result{}, err
			}
			text, facts, err := collect(
				ctx,
				Resolve(f.dir, a.Path),
				a.Limit,
				func(rel, _ string) []string {
					if matcher(rel) {
						return []string{rel}
					}
					return nil
				},
			)
			return Result{Text: text, Facts: facts}, err
		},
	}
}

func (f files) grep() Tool {
	return Tool{
		ReadKey: independentRead,
		Spec: spec("grep_files",
			"Search file contents with a regular expression (Go RE2 syntax). "+
				"include restricts file names with a glob. Results are path:line: text.",
			`{"query":{"type":"string"},"path":{"type":"string"},"include":{"type":"string"},`+
				`"limit":{"type":"integer","minimum":1}}`,
			"query"),
		Run: func(ctx context.Context, args json.RawMessage) (Result, error) {
			var a struct {
				Query   string `json:"query"`
				Path    string `json:"path"`
				Include string `json:"include"`
				Limit   int    `json:"limit"`
			}
			if err := decode(args, &a); err != nil {
				return Result{}, err
			}
			text, facts, err := grep(ctx, Resolve(f.dir, a.Path), a.Query, a.Include, a.Limit)
			return Result{Text: text, Facts: facts}, err
		},
	}
}

func grep(
	ctx context.Context,
	root, query, include string,
	most int,
) (string, *event.Facts, error) {
	pattern, err := regexp.Compile(query)
	if err != nil {
		return "", nil, err
	}
	included := func(string) bool { return true }
	if include != "" {
		if included, err = globMatcher(include); err != nil {
			return "", nil, err
		}
	}
	return collect(ctx, root, most, func(rel, path string) []string {
		if !included(rel) {
			return nil
		}
		return grepFile(path, rel, pattern)
	})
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
		text := scanner.Bytes()
		if bytes.IndexByte(text, 0) >= 0 {
			return nil
		}
		if pattern.Match(text) {
			out = append(out, fmt.Sprintf("%s:%d: %s", rel, line, clip(string(text))))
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

// collect walks root and joins what match returns for each file, up to
// most results (default defaultMatches).
func collect(
	ctx context.Context,
	root string,
	most int,
	match func(rel, path string) []string,
) (string, *event.Facts, error) {
	if most <= 0 {
		most = defaultMatches
	}
	var out []string
	files := 0
	err := walk(ctx, root, func(rel, path string) error {
		found := match(rel, path)
		if len(found) > 0 {
			files++
		}
		if out = append(out, found...); len(out) >= most {
			return errLimit
		}
		return nil
	})
	limited := errors.Is(err, errLimit)
	if err != nil && !limited {
		return "", nil, err
	}
	out = out[:min(len(out), most)]
	facts := &event.Facts{Search: &event.SearchFacts{
		Matches: len(out), Files: files, Limited: limited,
	}}
	if len(out) == 0 {
		return "no matches", facts, nil
	}
	text := strings.Join(out, "\n")
	if limited {
		text += "\n[limit reached; narrow the search]"
	}
	return text, facts, nil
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
