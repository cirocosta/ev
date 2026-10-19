package skill

import (
	"fmt"
	"regexp"
	"strings"
)

var mention = regexp.MustCompile(`\$[A-Za-z0-9][A-Za-z0-9_-]*`)

// Mentioned selects unique known $names, rejecting ambiguous names.
func Mentioned(catalog []Skill, text string) ([]Skill, error) {
	var selected []Skill
	seen := make(map[string]bool)
	for _, match := range mention.FindAllStringIndex(text, -1) {
		if match[0] > 0 && nameByte(text[match[0]-1]) {
			continue
		}
		name := text[match[0]+1 : match[1]]
		if seen[name] {
			continue
		}
		seen[name] = true
		found, err := named(catalog, name)
		if err != nil {
			return nil, err
		}
		selected = append(selected, found...)
	}
	if len(selected) > 16 {
		return nil, fmt.Errorf("a turn can invoke at most 16 skills; start a new turn for the rest")
	}
	return selected, nil
}

func named(catalog []Skill, name string) ([]Skill, error) {
	var found []Skill
	for _, entry := range catalog {
		if entry.Name == name {
			found = append(found, entry)
		}
	}
	if len(found) > 1 {
		var paths []string
		for _, entry := range found {
			paths = append(paths, entry.Path)
		}
		return nil, fmt.Errorf(
			"skill %q is ambiguous; use the skill tool with an exact location: %s",
			name,
			strings.Join(paths, ", "),
		)
	}
	return found, nil
}

func nameByte(b byte) bool {
	return b >= 'a' && b <= 'z' || b >= 'A' && b <= 'Z' ||
		b >= '0' && b <= '9' || b == '_' || b == '-' || b == '$'
}
