package browser

import (
	"fmt"
	"strings"
	"unicode"
	"unicode/utf8"
)

type inputKey struct {
	Key       string
	Code      string
	Virtual   int
	Text      string
	Modifiers int
}

func parseInputKey(chord string) (inputKey, error) {
	var key inputKey
	parts := strings.Split(chord, "+")
	for _, part := range parts[:len(parts)-1] {
		bit := keyModifier(part)
		if bit == 0 {
			return key, fmt.Errorf(
				"unknown key modifier %q; use Control, Meta, Alt, or Shift",
				part,
			)
		}
		key.Modifiers |= bit
	}
	name := parts[len(parts)-1]
	if named, ok := namedInputKey(name); ok {
		named.Modifiers = key.Modifiers
		if key.Modifiers&7 != 0 {
			named.Text = ""
		}
		return named, nil
	}
	return characterInputKey(name, key.Modifiers)
}

func characterInputKey(name string, modifiers int) (inputKey, error) {
	key := inputKey{Modifiers: modifiers}
	if utf8.RuneCountInString(name) != 1 {
		return key, fmt.Errorf("unknown key %q; use a named key or one character", name)
	}
	key.Key, key.Text = name, name
	ch, _ := utf8.DecodeRuneInString(name)
	if ch >= 'a' && ch <= 'z' || ch >= 'A' && ch <= 'Z' {
		key.Code = "Key" + strings.ToUpper(name)
		key.Virtual = int(unicode.ToUpper(ch))
	}
	if ch >= '0' && ch <= '9' {
		key.Code = "Digit" + name
		key.Virtual = int(ch)
	}
	if key.Modifiers&8 != 0 {
		key.Key = strings.ToUpper(key.Key)
		key.Text = key.Key
	}
	if key.Modifiers&7 != 0 {
		key.Text = ""
	}
	return key, nil
}

func keyModifier(name string) int {
	switch strings.ToLower(name) {
	case "alt":
		return 1
	case "control", "ctrl":
		return 2
	case "meta", "cmd", "command":
		return 4
	case "shift":
		return 8
	}
	return 0
}

func namedInputKey(name string) (inputKey, bool) {
	names := map[string]inputKey{
		"Enter":      {Key: "Enter", Code: "Enter", Virtual: 13, Text: "\r"},
		"Tab":        {Key: "Tab", Code: "Tab", Virtual: 9},
		"Escape":     {Key: "Escape", Code: "Escape", Virtual: 27},
		"Backspace":  {Key: "Backspace", Code: "Backspace", Virtual: 8},
		"Delete":     {Key: "Delete", Code: "Delete", Virtual: 46},
		"ArrowLeft":  {Key: "ArrowLeft", Code: "ArrowLeft", Virtual: 37},
		"ArrowUp":    {Key: "ArrowUp", Code: "ArrowUp", Virtual: 38},
		"ArrowRight": {Key: "ArrowRight", Code: "ArrowRight", Virtual: 39},
		"ArrowDown":  {Key: "ArrowDown", Code: "ArrowDown", Virtual: 40},
		"Home":       {Key: "Home", Code: "Home", Virtual: 36},
		"End":        {Key: "End", Code: "End", Virtual: 35},
		"PageUp":     {Key: "PageUp", Code: "PageUp", Virtual: 33},
		"PageDown":   {Key: "PageDown", Code: "PageDown", Virtual: 34},
		"Space":      {Key: " ", Code: "Space", Virtual: 32, Text: " "},
		"Insert":     {Key: "Insert", Code: "Insert", Virtual: 45},
	}
	key, ok := names[name]
	return key, ok
}
