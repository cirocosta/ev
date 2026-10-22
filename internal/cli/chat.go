package cli

import (
	"cmp"
	"path/filepath"
	"slices"
	"sync"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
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
	// lists its models; it may use the network.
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
// models allow images and get the default window.
func (api chatAPI) describe(models []chatModel, base, id string) (int, *bool) {
	i := slices.IndexFunc(models, func(m chatModel) bool { return m.ID == id })
	var m chatModel
	switch {
	case i >= 0:
		m = models[i]
	case api.lookup != nil:
		m, _ = api.lookup(base, id)
	}
	return cmp.Or(max(m.ContextTokens, 0), defaultChatWindow), m.Vision
}

// chatProvider makes api a provider. Runtimes are built once per model,
// on the turn goroutine, so a model lookup never runs under a session lock.
func (a *app) chatProvider(api chatAPI) provider {
	models := api.models(a.paths.ConfigDir)
	ids := make([]string, 0, len(models))
	for _, m := range models {
		ids = append(ids, m.ID)
	}
	var mu sync.Mutex
	cache := make(map[string]agent.Native)
	cached := func(model string) (agent.Native, bool) {
		mu.Lock()
		defer mu.Unlock()
		runtime, ok := cache[model]
		return runtime, ok
	}
	return provider{
		name:   api.name,
		model:  api.model,
		models: ids,
		runtime: func(s event.Settings) (agent.Runtime, error) {
			base, err := llm.ChatBase(api.base, api.baseEnv, a.getenv(api.baseEnv))
			if err != nil {
				return nil, err
			}
			if runtime, ok := cached(s.Model); ok {
				return runtime, nil
			}
			window, vision := api.describe(models, base, s.Model)
			p, err := llm.NewChat(llm.ChatConfig{
				Name:    api.name,
				Model:   s.Model,
				URL:     base + "/chat/completions",
				Key:     func() (string, error) { return api.auth.Key(a.paths.ConfigDir, a.io.Getenv) },
				Version: a.version,
				Vision:  vision,
				Auth:    api.auth,
				Headers: api.headers,
			})
			if err != nil {
				return nil, err
			}
			mu.Lock()
			defer mu.Unlock()
			if runtime, ok := cache[s.Model]; ok {
				return runtime, nil
			}
			runtime := agent.Native{Provider: p, Window: window}
			cache[s.Model] = runtime
			return runtime, nil
		},
	}
}

func (a *app) getenv(name string) string {
	if a.io.Getenv == nil {
		return ""
	}
	return a.io.Getenv(name)
}
