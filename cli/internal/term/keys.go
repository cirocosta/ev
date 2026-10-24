package term

import (
	"strings"
	"unicode/utf8"
)

// Key kinds.
const (
	KeyRune = iota
	KeyEnter
	KeyTab
	KeyNewline
	KeyBackspace
	KeyDelete
	KeyLeft
	KeyRight
	KeyUp
	KeyDown
	KeyHome
	KeyEnd
	KeyWordLeft
	KeyWordRight
	KeyDeleteWord
	KeyKillLine
	KeyKillToEnd
	KeyEsc
	KeyInterrupt
	KeyEOF
	KeySuspend
	KeyRedraw
	KeyPaste
)

// Key is one decoded key press, or a whole bracketed paste.
type Key struct {
	Kind int
	Rune rune
	Text string
}

const (
	pasteStart = "\x1b[200~"
	pasteEnd   = "\x1b[201~"
)

var controls = map[byte]int{
	'\r': KeyEnter, '\t': KeyTab, '\n': KeyNewline, 0x7f: KeyBackspace, 0x08: KeyBackspace,
	0x01: KeyHome, 0x05: KeyEnd, 0x03: KeyInterrupt, 0x04: KeyEOF, 0x15: KeyKillLine,
	0x0b: KeyKillToEnd, 0x17: KeyDeleteWord, 0x1a: KeySuspend, 0x0c: KeyRedraw,
	0x02: KeyLeft, 0x06: KeyRight,
}

var sequences = map[string]int{
	"\x1b[A": KeyUp, "\x1b[B": KeyDown, "\x1b[C": KeyRight, "\x1b[D": KeyLeft,
	"\x1bOA": KeyUp, "\x1bOB": KeyDown, "\x1bOC": KeyRight, "\x1bOD": KeyLeft,
	"\x1b[H": KeyHome, "\x1b[F": KeyEnd, "\x1b[1~": KeyHome, "\x1b[4~": KeyEnd,
	"\x1b[3~": KeyDelete, "\x1b[1;5C": KeyWordRight, "\x1b[1;5D": KeyWordLeft,
	"\x1b[1;3C": KeyWordRight, "\x1b[1;3D": KeyWordLeft, "\x1bf": KeyWordRight,
	"\x1bb": KeyWordLeft, "\x1b\x7f": KeyDeleteWord, "\x1b\r": KeyNewline,
}

// Decoder turns terminal input into keys. A lone escape byte stays
// pending until more input arrives or Flush is called.
type Decoder struct {
	pending []byte
	paste   *strings.Builder
}

// Feed decodes data and returns the complete keys in it.
func (d *Decoder) Feed(data []byte) []Key {
	d.pending = append(d.pending, data...)
	var keys []Key
	for len(d.pending) > 0 {
		key, size := d.next()
		if size == 0 {
			break
		}
		d.pending = d.pending[size:]
		if key != nil {
			keys = append(keys, *key)
		}
	}
	return keys
}

// Pending reports whether an escape waits for the rest of a sequence.
func (d *Decoder) Pending() bool {
	return d.paste == nil && len(d.pending) > 0 && d.pending[0] == 0x1b
}

// Flush gives up on a pending sequence: the escape becomes the Esc key and
// the bytes after it are decoded as typed.
func (d *Decoder) Flush() []Key {
	if !d.Pending() {
		return nil
	}
	rest := d.pending[1:]
	d.pending = nil
	return append([]Key{{Kind: KeyEsc}}, d.Feed(rest)...)
}

// next decodes one key from the start of pending. A size of zero means
// more input is needed; a nil key with a size skips ignored input.
func (d *Decoder) next() (*Key, int) {
	if d.paste != nil {
		return d.pasted()
	}
	data := d.pending
	switch {
	case data[0] == 0x1b:
		return d.escape()
	case data[0] < 0x20 || data[0] == 0x7f:
		if kind, ok := controls[data[0]]; ok {
			return &Key{Kind: kind}, 1
		}
		return nil, 1
	case !utf8.FullRune(data):
		return nil, 0
	}
	r, size := utf8.DecodeRune(data)
	return &Key{Kind: KeyRune, Rune: r}, size
}

func (d *Decoder) escape() (*Key, int) {
	data := string(d.pending)
	if strings.HasPrefix(data, pasteStart) {
		d.paste = &strings.Builder{}
		return nil, len(pasteStart)
	}
	if len(data) == 1 {
		return nil, 0
	}
	for sequence, kind := range sequences {
		if strings.HasPrefix(data, sequence) {
			return &Key{Kind: kind}, len(sequence)
		}
	}
	if data[1] != '[' && data[1] != 'O' {
		// an unknown Alt combination: drop the escape, keep the key.
		return nil, 1
	}
	return nil, sequenceEnd(data)
}

// sequenceEnd returns the length of the complete control sequence at the
// start of data, so that an unknown one is skipped, or zero when it is
// not complete yet.
func sequenceEnd(data string) int {
	for i := 2; i < len(data); i++ {
		if data[i] >= 0x40 && data[i] <= 0x7e {
			return i + 1
		}
	}
	return 0
}

func (d *Decoder) pasted() (*Key, int) {
	data := string(d.pending)
	if end := strings.Index(data, pasteEnd); end >= 0 {
		d.paste.WriteString(data[:end])
		text := d.paste.String()
		d.paste = nil
		return &Key{Kind: KeyPaste, Text: text}, end + len(pasteEnd)
	}
	// keep a possible start of the end marker for the next read.
	keep := 0
	for i := 1; i < len(pasteEnd) && i <= len(data); i++ {
		if strings.HasSuffix(data, pasteEnd[:i]) {
			keep = i
		}
	}
	d.paste.WriteString(data[:len(data)-keep])
	if keep == len(data) {
		return nil, 0
	}
	return nil, len(data) - keep
}
