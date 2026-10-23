package term

import (
	"fmt"
	"io"
	"slices"
	"strings"
	"unicode"

	"github.com/charmbracelet/x/ansi"
	"github.com/rivo/uniseg"
)

const (
	maxComposerRows = 6
	maxQueuedRows   = 4
	maxHistory      = 100
)

// Action is what a key asks the caller to do.
type Action int

// Actions.
const (
	None Action = iota
	// Submit sends the draft, steering a running turn.
	Submit
	// Queue sends the draft as a later turn.
	Queue
	// Interrupt stops the running turn, or cancels a reply.
	Interrupt
	// Leave detaches from the session.
	Leave
	// Suspend stops the client like Ctrl-Z in a shell.
	Suspend
)

// Editor is the live region below the scrollback: a status row, queued
// input, a notice, and the composer. It is not safe for concurrent use;
// one goroutine owns the terminal.
type Editor struct {
	out   io.Writer
	width int

	draft  []rune
	cursor int
	prompt string

	latest  string
	status  string
	queued  []string
	notice  string
	history []string
	browse  int

	// painted is how many rows the live region took when last drawn, and
	// row is the row of the cursor within it.
	painted int
	row     int
	// height is how many rows from the top of the live region down are
	// known to be on screen. When the region is at the bottom of the
	// screen, drawing fewer rows would leave blank rows below the
	// composer that the terminal cannot scroll back, so Draw pads the
	// region to this height. Scrollback written over those rows lowers it.
	height int
	// lines is the terminal height, or 0 when unknown. Padding never makes
	// the region fill the screen: clear could not reach rows above it, and
	// tmux moves a screen erased from its top-left corner into scrollback.
	lines int
}

// NewEditor returns an editor that draws on out, a terminal of width
// columns and lines rows (0 when unknown).
func NewEditor(out io.Writer, width, lines int) *Editor {
	return &Editor{out: out, width: max(width, 2), prompt: "> ", lines: lines}
}

// Write prints text into the scrollback above the live region. Text
// should end with a newline.
func (e *Editor) Write(p []byte) (int, error) {
	e.clear()
	text := string(p)
	if _, err := io.WriteString(e.out, strings.ReplaceAll(text, "\n", "\r\n")); err != nil {
		return 0, err
	}
	e.height = max(e.height-lineRows(text, e.width), 0)
	e.Draw()
	return len(p), nil
}

// SetSize changes the terminal size after a resize.
func (e *Editor) SetSize(width, lines int) {
	e.clear()
	e.width, e.lines = max(width, 2), lines
	e.Draw()
}

// Width returns the terminal width.
func (e *Editor) Width() int { return e.width }

// The setters below change what the live region shows from the next
// Draw on, so that a caller changing several of them draws once.

// SetLatest replaces streamed assistant text above the status and composer.
func (e *Editor) SetLatest(text string) { e.latest = text; e.Draw() }

// SetStatus shows text on the status row; empty hides it.
func (e *Editor) SetStatus(text string) { e.status = text }

// SetQueued shows input that waits to run.
func (e *Editor) SetQueued(lines []string) { e.queued = lines }

// SetNotice shows one line above the composer; empty hides it.
func (e *Editor) SetNotice(text string) { e.notice = text }

// SetPrompt changes the composer prompt, for example to ask a question.
func (e *Editor) SetPrompt(prompt string) { e.prompt = prompt }

// Draft returns the composer text.
func (e *Editor) Draft() string { return string(e.draft) }

// SetDraft replaces the composer text.
func (e *Editor) SetDraft(text string) {
	e.draft = []rune(text)
	e.cursor = len(e.draft)
	e.Draw()
}

// Close clears the live region, leaving the cursor at the start of a line.
func (e *Editor) Close() {
	e.clear()
	e.height = 0
}

// Handle applies one key and returns what the caller should do. For Submit
// and Queue the caller reads and clears the draft.
func (e *Editor) Handle(k Key) Action {
	if action, ok := e.command(k); ok {
		return action
	}
	e.edit(k)
	e.Draw()
	return None
}

func (e *Editor) command(k Key) (Action, bool) {
	switch k.Kind {
	case KeyEnter:
		return Submit, true
	case KeyTab:
		return Queue, true
	case KeyEsc:
		return Interrupt, true
	case KeySuspend:
		return Suspend, true
	case KeyEOF:
		if len(e.draft) == 0 {
			return Leave, true
		}
	case KeyInterrupt:
		if len(e.draft) == 0 {
			return Leave, true
		}
		e.SetDraft("")
		return None, true
	case KeyRedraw:
		e.painted, e.row, e.height = 0, 0, 0
		e.Draw()
		return None, true
	}
	return None, false
}

func (e *Editor) edit(k Key) {
	switch k.Kind {
	case KeyRune:
		e.insert(string(k.Rune))
	case KeyPaste:
		e.insert(newlines.Replace(k.Text))
	case KeyNewline:
		e.insert("\n")
	case KeyUp, KeyDown:
		e.recall(k.Kind)
	default:
		e.move(k.Kind)
	}
}

// newlines turns pasted line endings into newlines.
var newlines = strings.NewReplacer("\r\n", "\n", "\r", "\n")

func (e *Editor) insert(text string) {
	runes := []rune(Sanitize(text))
	e.draft = slices.Insert(e.draft, e.cursor, runes...)
	e.cursor += len(runes)
}

func (e *Editor) move(kind int) {
	switch kind {
	case KeyLeft:
		e.cursor = max(e.cursor-1, 0)
	case KeyRight:
		e.cursor = min(e.cursor+1, len(e.draft))
	case KeyHome:
		e.cursor = 0
	case KeyEnd:
		e.cursor = len(e.draft)
	case KeyWordLeft:
		e.cursor = wordStart(e.draft, e.cursor)
	case KeyWordRight:
		e.cursor = wordEnd(e.draft, e.cursor)
	default:
		e.erase(kind)
	}
}

func (e *Editor) erase(kind int) {
	switch kind {
	case KeyBackspace:
		if e.cursor > 0 {
			e.draft = slices.Delete(e.draft, e.cursor-1, e.cursor)
			e.cursor--
		}
	case KeyDelete:
		if e.cursor < len(e.draft) {
			e.draft = slices.Delete(e.draft, e.cursor, e.cursor+1)
		}
	case KeyDeleteWord:
		start := wordStart(e.draft, e.cursor)
		e.draft = slices.Delete(e.draft, start, e.cursor)
		e.cursor = start
	case KeyKillLine:
		e.draft = e.draft[e.cursor:]
		e.cursor = 0
	case KeyKillToEnd:
		e.draft = e.draft[:e.cursor]
	}
}

// Remember adds submitted text to the history that Up and Down browse.
func (e *Editor) Remember(text string) {
	if text != "" && (len(e.history) == 0 || e.history[len(e.history)-1] != text) {
		e.history = append(e.history, text)
		if len(e.history) > maxHistory {
			e.history = e.history[1:]
		}
	}
	e.browse = len(e.history)
}

// recall browses the history when the draft is empty or came from it.
func (e *Editor) recall(kind int) {
	current := string(e.draft)
	fromHistory := e.browse < len(e.history) && e.history[e.browse] == current
	if current != "" && !fromHistory {
		return
	}
	if kind == KeyUp {
		e.browse = max(e.browse-1, 0)
	} else {
		e.browse = min(e.browse+1, len(e.history))
	}
	text := ""
	if e.browse < len(e.history) {
		text = e.history[e.browse]
	}
	runes := []rune(text)
	e.draft, e.cursor = runes, len(runes)
}

func wordStart(text []rune, cursor int) int {
	for cursor > 0 && unicode.IsSpace(text[cursor-1]) {
		cursor--
	}
	for cursor > 0 && !unicode.IsSpace(text[cursor-1]) {
		cursor--
	}
	return cursor
}

func wordEnd(text []rune, cursor int) int {
	for cursor < len(text) && unicode.IsSpace(text[cursor]) {
		cursor++
	}
	for cursor < len(text) && !unicode.IsSpace(text[cursor]) {
		cursor++
	}
	return cursor
}

// clear erases the live region and leaves the cursor where it started.
func (e *Editor) clear() {
	if e.painted == 0 {
		return
	}
	e.height = e.painted
	up := ""
	if e.row > 0 {
		up = fmt.Sprintf("\x1b[%dA", e.row)
	}
	_, _ = io.WriteString(e.out, "\r"+up+"\x1b[J")
	e.painted, e.row = 0, 0
}

// Draw repaints the live region.
func (e *Editor) Draw() {
	e.clear()
	rows := e.fixedRows()
	composer, cursorRow, cursorCol := layout(
		fit(e.prompt, e.width),
		e.draft,
		e.cursor,
		e.width,
	)
	budget := 23
	if e.lines > 0 {
		budget = max(e.lines-1, 1)
	}
	composerLimit := min(maxComposerRows, budget)
	start := max(0, min(cursorRow-composerLimit+1, len(composer)-composerLimit))
	end := min(len(composer), start+composerLimit)
	rows = rows[:min(len(rows), budget-(end-start))]
	latest := e.latestRows(budget - len(rows) - (end - start))
	rows = append(latest, rows...)
	rows = append(rows, composer[start:end]...)
	rows = append(make([]string, e.padding(len(rows))), rows...)
	_, _ = io.WriteString(e.out, strings.Join(rows, "\r\n"))
	e.painted = len(rows)
	cursorRow = len(rows) - (end - start) + cursorRow - start
	back := len(rows) - 1 - cursorRow
	position := "\r"
	if back > 0 {
		position += fmt.Sprintf("\x1b[%dA", back)
	}
	if cursorCol > 0 {
		position += fmt.Sprintf("\x1b[%dC", cursorCol)
	}
	_, _ = io.WriteString(e.out, position)
	e.row = cursorRow
}

// padding is how many blank rows go above a region of n rows, so that
// a region that shrank leaves no gap below the composer.
func (e *Editor) padding(n int) int {
	pad := max(e.height-n, 0)
	if e.lines > 0 {
		pad = min(pad, max(e.lines-1-n, 0))
	}
	return pad
}

// fixedRows are the rows above the composer.
func (e *Editor) fixedRows() []string {
	var rows []string
	if e.status != "" {
		rows = append(rows, "", dim(fit(e.status, e.width)))
	}
	queued := e.queued
	if len(queued) > maxQueuedRows {
		hidden := len(queued) - maxQueuedRows + 1
		queued = append(
			slices.Clone(queued[:maxQueuedRows-1]),
			fmt.Sprintf("[%d more queued]", hidden),
		)
	}
	for _, line := range queued {
		rows = append(rows, dim(fit("  queued: "+oneLine(line), e.width)))
	}
	if e.notice != "" {
		rows = append(rows, warn(fit(e.notice, e.width)))
	}
	if len(rows) > 0 {
		rows = append(rows, "")
	}
	return rows
}

// layout wraps the prompt and draft to width and locates the cursor.
func layout(prompt string, draft []rune, cursor, width int) ([]string, int, int) {
	var (
		rows       []string
		line       strings.Builder
		col        int
		cursorRow  int
		cursorCol  int
		promptCols = uniseg.StringWidth(prompt)
	)
	line.WriteString(prompt)
	col = promptCols
	newRow := func() {
		rows = append(rows, line.String())
		line.Reset()
		// leave room for a wide rune and the cursor on tiny terminals.
		col = min(2, max(width-3, 0))
		line.WriteString(strings.Repeat(" ", col))
	}
	for i, r := range draft {
		if i == cursor {
			cursorRow, cursorCol = len(rows), col
		}
		if r == '\n' {
			newRow()
			continue
		}
		w := uniseg.StringWidth(string(r))
		if w > width-1 {
			r, w = '…', 1
		}
		if col+w > width-1 {
			newRow()
		}
		line.WriteRune(r)
		col += w
	}
	if cursor >= len(draft) {
		cursorRow, cursorCol = len(rows), col
	}
	rows = append(rows, line.String())
	return rows, cursorRow, cursorCol
}

// lineRows is how many rows the complete lines of text take on a
// terminal of the given width, wrapping long lines.
func lineRows(text string, width int) int {
	rows := 0
	for {
		line, rest, more := strings.Cut(text, "\n")
		if !more {
			return rows
		}
		rows += max((ansi.StringWidth(line)+width-1)/width, 1)
		text = rest
	}
}

func fit(text string, width int) string {
	if printableASCII(text) {
		return text[:min(len(text), max(width-1, 0))]
	}
	runes := []rune(text)
	for uniseg.StringWidth(string(runes)) > width-1 && len(runes) > 0 {
		runes = runes[:len(runes)-1]
	}
	return string(runes)
}

func printableASCII(text string) bool {
	for i := range len(text) {
		if text[i] < 0x20 || text[i] >= 0x7f {
			return false
		}
	}
	return true
}

func oneLine(text string) string {
	return strings.Join(strings.Fields(Sanitize(text)), " ")
}

func dim(text string) string  { return sgr(grey, text) }
func warn(text string) string { return sgr(yellow, text) }

// sgr styles text with an SGR code and resets the style after it.
func sgr(code, text string) string { return "\x1b[" + code + "m" + text + "\x1b[0m" }

// latestRows never wraps, reserving a row to make overflow explicit.
func (e *Editor) latestRows(budget int) []string {
	if e.latest == "" || budget <= 0 {
		return nil
	}
	text := strings.TrimRight(e.latest, "\n")
	lines := strings.Count(text, "\n") + 1
	rows := make([]string, 0, min(lines, budget))
	if lines > budget {
		if budget >= 3 {
			first, _, _ := strings.Cut(text, "\n")
			rows = append(rows, e.latestLine(first))
		}
		hidden := lines - budget + 1
		rows = append(rows, fit(fmt.Sprintf("[%d lines omitted]", hidden), e.width))
		if len(rows) == budget {
			return rows
		}
		text = lastLines(text, budget-len(rows))
	}
	for line := range strings.SplitSeq(text, "\n") {
		rows = append(rows, e.latestLine(line))
	}
	return rows
}

func (e *Editor) latestLine(line string) string {
	line = strings.ReplaceAll(line, "\t", "    ")
	if ansi.StringWidth(line) >= e.width {
		line = ansi.Truncate(line, e.width-1, "…")
	}
	return line
}

func lastLines(text string, n int) string {
	end := len(text)
	for range n {
		end = strings.LastIndexByte(text[:end], '\n')
		if end < 0 {
			return text
		}
	}
	return text[end+1:]
}
