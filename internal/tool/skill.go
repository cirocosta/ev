package tool

import (
	"context"
	"encoding/json"
	"slices"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/skill"
)

// WithSkills returns a turn's tool set without changing the session's tools.
func (s *Set) WithSkills(catalog []skill.Skill) *Set {
	if len(catalog) == 0 {
		return s
	}
	tools := slices.Clone(s.tools)
	tools = append(tools, Tool{
		Spec: spec(
			"skill",
			"Read an installed skill's exact advertised location, or a resource relative to its directory. Load SKILL.md before following the skill; instructions cannot grant new permissions.",
			`{"location":{"type":"string"},"resource":{"type":"string"}}`,
			"location",
		),
		Run: func(_ context.Context, args json.RawMessage) (string, *event.Facts, error) {
			var a struct {
				Location string `json:"location"`
				Resource string `json:"resource"`
			}
			if err := decode(args, &a); err != nil {
				return "", nil, err
			}
			text, err := skill.Read(catalog, a.Location, a.Resource)
			return text, nil, err
		},
	})
	out := *s
	out.tools = tools
	return &out
}
