package computer

import (
	"errors"
	"fmt"
	"strings"
)

// virtual key codes name physical keys in the macOS US layout; text uses Unicode
// injection instead. Chords deliberately exclude arbitrary key codes.
var keyCodes = map[string]uint16{
	"a":         0,
	"s":         1,
	"d":         2,
	"f":         3,
	"h":         4,
	"g":         5,
	"z":         6,
	"x":         7,
	"c":         8,
	"v":         9,
	"b":         11,
	"q":         12,
	"w":         13,
	"e":         14,
	"r":         15,
	"y":         16,
	"t":         17,
	"1":         18,
	"2":         19,
	"3":         20,
	"4":         21,
	"6":         22,
	"5":         23,
	"=":         24,
	"9":         25,
	"7":         26,
	"-":         27,
	"8":         28,
	"0":         29,
	"]":         30,
	"o":         31,
	"u":         32,
	"[":         33,
	"i":         34,
	"p":         35,
	"enter":     36,
	"l":         37,
	"j":         38,
	"'":         39,
	"k":         40,
	";":         41,
	"\\":        42,
	",":         43,
	"/":         44,
	"n":         45,
	"m":         46,
	".":         47,
	"tab":       48,
	"space":     49,
	"`":         50,
	"backspace": 51,
	"escape":    53,
	"f1":        122,
	"f2":        120,
	"f3":        99,
	"f4":        118,
	"f5":        96,
	"f6":        97,
	"f7":        98,
	"f8":        100,
	"f9":        101,
	"f10":       109,
	"f11":       103,
	"f12":       111,
	"home":      115,
	"pageup":    116,
	"delete":    117,
	"end":       119,
	"pagedown":  121,
	"left":      123,
	"right":     124,
	"down":      125,
	"up":        126,
}

type modifier struct {
	key  uint16
	flag uint64
}

var modifiers = map[string]modifier{
	"cmd":     {55, 1 << 20},
	"shift":   {56, 1 << 17},
	"option":  {58, 1 << 19},
	"control": {59, 1 << 18},
}

func keyInputs(chord string) ([]input, error) {
	parts := strings.Split(strings.ToLower(chord), "+")
	if len(parts) > 5 || len(parts) == 0 {
		return nil, errors.New(
			"key needs one named key and optional Cmd/Shift/Option/Control modifiers",
		)
	}
	key, ok := keyCodes[parts[len(parts)-1]]
	if !ok {
		return nil, fmt.Errorf(
			"unsupported key; use a letter, digit, Enter, Tab, Escape, Space, arrow, navigation key or F1..F12, with optional Cmd/Shift/Option/Control prefixes",
		)
	}
	var out []input
	var flags uint64
	for _, name := range parts[:len(parts)-1] {
		m, ok := modifiers[name]
		if !ok || flags&m.flag != 0 {
			return nil, errors.New("key modifiers must be distinct Cmd, Shift, Option or Control")
		}
		flags |= m.flag
		out = append(out, input{kind: "key_down", key: m.key, flags: flags})
	}
	out = append(
		out,
		input{kind: "key_down", key: key, flags: flags},
		input{kind: "key_up", key: key, flags: flags},
	)
	for i := len(parts) - 2; i >= 0; i-- {
		m := modifiers[parts[i]]
		flags &^= m.flag
		out = append(out, input{kind: "key_up", key: m.key, flags: flags})
	}
	return out, nil
}
