package catalog

import (
	"cmp"
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
)

// Overrides reads the model overrides a user keeps for one provider:
// the codex built-in keeps its legacy models.json file, and every other
// provider, builtin or custom, reads models-<id>.json.
func (p Provider) Overrides(dir string) []Model {
	name := "models-" + p.ID + ".json"
	if p.overrideFile != "" {
		name = p.overrideFile
	}
	var models []Model
	readJSON(filepath.Join(dir, name), &models)
	return models
}

// Catalog merges the built-in models with the user's overrides, which
// extend the catalog and override its windows and image support.
func (p Provider) Catalog(dir string) []Model {
	return merge(p.Models, p.Overrides(dir))
}

// merge extends builtin with override: unknown ids append, and an
// override of a known id replaces its positive window and explicit
// image support.
func merge(builtin, override []Model) []Model {
	models := slices.Clone(builtin)
	for _, m := range override {
		if m.ID == "" {
			continue
		}
		i := slices.IndexFunc(models, func(known Model) bool { return known.ID == m.ID })
		if i < 0 {
			models = append(models, m)
			continue
		}
		if m.ContextTokens > 0 {
			models[i].ContextTokens = m.ContextTokens
		}
		if m.Vision != nil {
			models[i].Vision = m.Vision
		}
	}
	return models
}

// Describe returns the window and image support of model id from a
// merged catalog, asking the provider's list at base when the catalog
// lacks it. Unknown models allow images and get the default window.
// known says whether nothing more can be learned about the model, so a
// runtime built on it may be cached: found in the catalog, no list at
// all, or a list that answered. A failed list leaves the default a
// guess, and the turn still runs on it.
func (p Provider) Describe(cat []Model, base, id string) (window int, vision *bool, known bool) {
	i := slices.IndexFunc(cat, func(m Model) bool { return m.ID == id })
	var m Model
	switch {
	case i >= 0:
		m, known = cat[i], true
	case p.Lookup != nil:
		var ok bool
		if m, ok = p.Lookup(base, id); ok {
			known = true
		}
	default:
		known = true
	}
	return cmp.Or(max(m.ContextTokens, 0), DefaultWindow), m.Vision, known
}

// Budget returns the raw window and compaction threshold of a codex
// model: the built-in window, then the user's first override that names
// the model. Only built-in models compact at CompactPercent; an
// override describes a window, not the compaction share. A zero
// threshold keeps the native loop's existing 80%-of-usable policy.
func (p Provider) Budget(dir, id string) (window, threshold int) {
	m, known := builtin(p.Models, id)
	window = DefaultWindow
	if known {
		window = max(m.ContextTokens, 0)
	}
	var override int
	for _, m := range p.Overrides(dir) {
		if m.ID != id {
			continue
		}
		if m.ContextTokens > 0 {
			window = m.ContextTokens
		}
		override = m.AutoCompactTokens
		break
	}
	var ceiling int
	if known {
		ceiling = window * p.CompactPercent / 100
		threshold = ceiling
	} else {
		ceiling = (window - min(8192, window/4)) * 80 / 100
	}
	if override > 0 {
		threshold = min(override, ceiling)
	}
	return window, threshold
}

func builtin(models []Model, id string) (Model, bool) {
	i := slices.IndexFunc(models, func(m Model) bool { return m.ID == id })
	if i < 0 {
		return Model{}, false
	}
	return models[i], true
}

// readJSON decodes an optional config file into v; a missing or invalid
// file leaves v as it is.
func readJSON(path string, v any) {
	if data, err := os.ReadFile(path); err == nil {
		_ = json.Unmarshal(data, v)
	}
}
