package cli

import (
	"cmp"
	"path/filepath"
	"slices"

	"github.com/cirocosta/ev/internal/llm"
)

// defaultChatWindow is the context window of models no catalog describes.
const defaultChatWindow = 128000

// chatModel is what ev knows of one model of a chat completions provider.
type chatModel struct {
	ID            string `json:"id"`
	ContextTokens int    `json:"context_tokens"`
	Vision        *bool  `json:"vision"`
}

// chatAPI is an OpenAI-compatible Chat Completions provider: ev's own
// loop, tools and compaction run on any of them. Another such API is one
// more value of this type in the providers table.
type chatAPI struct {
	name  string
	model string
	// base is the API prefix; the baseEnv variable may point it at a
	// loopback fixture.
	base    string
	baseEnv string
	auth    llm.ChatAuth
	headers map[string]string
	// known is the built-in catalog, extended and overridden by
	// ~/.ev/models-NAME.json.
	known []chatModel
	// lookup describes a model the catalog lacks, when the provider
	// lists its models; it may use the network. The bool means the list
	// answered: true for found and for listed-but-absent, false when
	// the fetch failed.
	lookup func(base, id string) (chatModel, bool)
}

// models returns the catalog: the built-in models, then those of the
// user's models file, which also overrides known windows and vision.
func (api chatAPI) models(dir string) []chatModel {
	models := slices.Clone(api.known)
	var local []chatModel
	readJSON(filepath.Join(dir, "models-"+api.name+".json"), &local)
	for _, m := range local {
		if m.ID == "" {
			continue
		}
		i := slices.IndexFunc(models, func(known chatModel) bool { return known.ID == m.ID })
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

// describe returns the window and image support of model id. Unknown
// models allow images and get the default window. known says whether
// nothing more can be learned about the model, so a runtime built on it
// may be cached: found in a list, no lookup at all, or a lookup that
// answered. A failed lookup leaves the default a guess, and the turn
// still runs on it.
func (api chatAPI) describe(
	models []chatModel,
	base, id string,
) (window int, vision *bool, known bool) {
	i := slices.IndexFunc(models, func(m chatModel) bool { return m.ID == id })
	var m chatModel
	switch {
	case i >= 0:
		m, known = models[i], true
	case api.lookup != nil:
		var ok bool
		if m, ok = api.lookup(base, id); ok {
			known = true
		}
	default:
		known = true
	}
	return cmp.Or(max(m.ContextTokens, 0), defaultChatWindow), m.Vision, known
}

func (a *app) getenv(name string) string {
	if a.io.Getenv == nil {
		return ""
	}
	return a.io.Getenv(name)
}
