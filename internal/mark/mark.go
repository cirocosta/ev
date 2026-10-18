// Package mark finds the links of an assistant message that clients
// draw: refs to tool results of the session, [words](ev:ref/sh3), and
// file links, [parse.go:12](parse.go#L12). It parses CommonMark with
// strikethrough only, the dialect the viewer parses, so both find the
// same links.
package mark

import (
	"bytes"
	"encoding/json"
	"path"
	"regexp"
	"strconv"
	"strings"

	"github.com/yuin/goldmark"
	"github.com/yuin/goldmark/ast"
	"github.com/yuin/goldmark/extension"
	"github.com/yuin/goldmark/text"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// MaxRefs is how many refs one answer may make; later ones are invalid.
const MaxRefs = 5

const scheme = "ev:"

var (
	markdown = goldmark.New(goldmark.WithExtensions(extension.Strikethrough))
	shellID  = regexp.MustCompile(`^sh[0-9]+$`)
	lines    = regexp.MustCompile(`^L([0-9]+)(?:-L?([0-9]+))?$`)
)

// Find returns the marks of answer, resolving refs against the messages
// the model saw when it wrote it.
func Find(answer string, messages []event.Message) []event.Mark {
	marks := parse(answer)
	refs := 0
	for i := range marks {
		m := &marks[i]
		if m.Kind != event.MarkRef || m.Invalid != "" {
			continue
		}
		if refs++; refs > MaxRefs {
			m.Invalid = "over budget"
			continue
		}
		if m.Calls = resolve(m.Ref, messages); m.Calls == nil {
			m.Invalid = "unknown ref"
		}
	}
	return marks
}

// parse returns the ev: links and file links of source, in order.
func parse(source string) []event.Mark {
	src := []byte(source)
	doc := markdown.Parser().Parse(text.NewReader(src))
	var marks []event.Mark
	_ = ast.Walk(doc, func(n ast.Node, entering bool) (ast.WalkStatus, error) {
		link, ok := n.(*ast.Link)
		if !entering || !ok {
			return ast.WalkContinue, nil
		}
		if m, ok := linkMark(src, link); ok {
			marks = append(marks, m)
		}
		return ast.WalkSkipChildren, nil
	})
	return marks
}

// linkMark reads one link as a mark, if it is an ev: link or a file.
func linkMark(src []byte, link *ast.Link) (event.Mark, bool) {
	m, ok := classify(string(link.Destination))
	if !ok {
		return m, false
	}
	if m.Src, m.Text, ok = spans(src, link); !ok {
		return m, false
	}
	if m.Invalid == "" && inHeading(link) {
		m.Invalid = "in a heading"
	}
	return m, true
}

// classify reads a link destination as an ev: link or a file link.
func classify(dest string) (event.Mark, bool) {
	if rest, ok := strings.CutPrefix(dest, scheme); ok {
		kind, id, _ := strings.Cut(rest, "/")
		m := event.Mark{Kind: kind, Ref: id}
		switch {
		case kind != event.MarkRef:
			m.Ref, m.Invalid = "", "unsupported kind"
		case !shellID.MatchString(id):
			m.Invalid = "unknown ref"
		}
		return m, true
	}
	return file(dest)
}

// file reads a relative link inside the session directory, with an
// optional #L12 or #L12-L20 fragment.
func file(dest string) (event.Mark, bool) {
	name, fragment, _ := strings.Cut(dest, "#")
	clean := path.Clean(name)
	if name == "" || strings.Contains(name, ":") || strings.HasPrefix(name, "/") ||
		clean == ".." || strings.HasPrefix(clean, "../") || strings.ContainsAny(name, "?\\") {
		return event.Mark{}, false
	}
	m := event.Mark{Kind: event.MarkFile, Path: clean}
	if g := lines.FindStringSubmatch(fragment); g != nil {
		m.Line, _ = strconv.Atoi(g[1])
		m.EndLine, _ = strconv.Atoi(g[2])
	}
	return m, true
}

// spans finds the whole link and its words in src: the words lie
// between the link's first and last text, widened over emphasis and code
// delimiters to the brackets.
func spans(src []byte, link *ast.Link) (whole, words [2]int, ok bool) {
	first, last := textRange(link)
	if first < 0 {
		return whole, words, false
	}
	for first > 0 && delimiter(src[first-1]) {
		first--
	}
	for last < len(src) && delimiter(src[last]) {
		last++
	}
	if first == 0 || src[first-1] != '[' || !bytes.HasPrefix(src[last:], []byte("](")) {
		return whole, words, false
	}
	end := closing(src, last+2)
	if end < 0 {
		return whole, words, false
	}
	return [2]int{first - 1, end}, [2]int{first, last}, true
}

// textRange returns where the first text of n starts and its last text
// ends, or -1 when it has none.
func textRange(n ast.Node) (first, last int) {
	first, last = -1, -1
	_ = ast.Walk(n, func(n ast.Node, entering bool) (ast.WalkStatus, error) {
		if t, ok := n.(*ast.Text); entering && ok {
			if first < 0 {
				first = t.Segment.Start
			}
			last = t.Segment.Stop
		}
		return ast.WalkContinue, nil
	})
	return first, last
}

func delimiter(c byte) bool { return strings.IndexByte("*_~`", c) >= 0 }

// closing returns the offset after the ")" that ends a link whose
// destination starts at i, or -1.
func closing(src []byte, i int) int {
	i = skipSpace(src, skipDestination(src, skipSpace(src, i)))
	if i < len(src) && strings.IndexByte(`"'(`, src[i]) >= 0 {
		i = skipSpace(src, skipTitle(src, i))
	}
	if i >= len(src) || src[i] != ')' {
		return -1
	}
	return i + 1
}

// skipDestination returns the offset after a link destination at i:
// <...>, or text up to a space or an unbalanced ")".
func skipDestination(src []byte, i int) int {
	if i < len(src) && src[i] == '<' {
		if end := bytes.IndexByte(src[i:], '>'); end >= 0 {
			return i + end + 1
		}
		return len(src)
	}
	depth := 0
	for ; i < len(src) && src[i] > ' '; i++ {
		switch {
		case src[i] == '\\':
			i++
		case src[i] == '(':
			depth++
		case src[i] == ')' && depth == 0:
			return i
		case src[i] == ')':
			depth--
		}
	}
	return i
}

// skipTitle returns the offset after a link title that opens at i with
// ", ', or (.
func skipTitle(src []byte, i int) int {
	shut := src[i]
	if shut == '(' {
		shut = ')'
	}
	for i++; i < len(src) && src[i] != shut; i++ {
		if src[i] == '\\' {
			i++
		}
	}
	return i + 1
}

func skipSpace(src []byte, i int) int {
	for i < len(src) && (src[i] == ' ' || src[i] == '\t' || src[i] == '\n') {
		i++
	}
	return i
}

func inHeading(n ast.Node) bool {
	for p := n.Parent(); p != nil; p = p.Parent() {
		if _, ok := p.(*ast.Heading); ok {
			return true
		}
	}
	return false
}

// resolve finds the tool calls a shell id names among messages: the most
// recent run of that id, since a new shell manager starts at sh1 again,
// then the polls and stops after it. Without a run, as when compaction
// dropped it, the latest result with the id stands alone.
func resolve(id string, messages []event.Message) []string {
	actions := map[string]string{}
	var results []string
	for _, m := range messages {
		for _, call := range m.ToolCalls {
			actions[call.ID] = action(call)
		}
		if m.Role == llm.Tool && m.Facts != nil && m.Facts.Shell != nil && m.Facts.Shell.ID == id {
			results = append(results, m.ToolCallID)
		}
	}
	for i := len(results) - 1; i >= 0; i-- {
		if actions[results[i]] == "run" {
			return results[i:]
		}
	}
	if len(results) == 0 {
		return nil
	}
	return results[len(results)-1:]
}

// action is the action argument of a shell call.
func action(call llm.ToolCall) string {
	var args struct {
		Action string `json:"action"`
	}
	_ = json.Unmarshal(call.Arguments, &args)
	return args.Action
}
