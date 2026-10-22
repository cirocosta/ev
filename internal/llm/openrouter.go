package llm

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"slices"
)

// OpenRouter provider defaults.
const (
	OpenRouterName         = "openrouter"
	OpenRouterDefaultModel = "z-ai/glm-5.3-flash"
	// OpenRouterURL is the canonical OpenRouter API prefix.
	OpenRouterURL = "https://openrouter.ai/api/v1"
)

// OpenRouterAuth is where the OpenRouter key lives.
var OpenRouterAuth = ChatAuth{
	Label: "OpenRouter",
	File:  "openrouter-auth.json",
	Env:   "OPENROUTER_API_KEY",
}

// OpenRouterHeaders attribute requests to ev, as OpenRouter recommends.
var OpenRouterHeaders = map[string]string{
	"HTTP-Referer": "https://github.com/cirocosta/ev",
	"X-Title":      "ev",
}

// ModelInfo is what a provider's model list says about one model.
type ModelInfo struct {
	ID            string
	ContextTokens int
	Vision        bool
}

// OpenRouterModels lists the models of the OpenRouter API at base. The
// list is public: it sends no credentials.
func OpenRouterModels(ctx context.Context, base, version string) ([]ModelInfo, error) {
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, base+"/models", nil)
	if err != nil {
		return nil, err
	}
	request.Header.Set("User-Agent", "cirocosta/ev/"+version)
	client := http.Client{
		Transport:     modelTransport(),
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
	}
	response, err := client.Do(request)
	if err != nil {
		return nil, fmt.Errorf("list OpenRouter models: %w", err)
	}
	defer func() { _ = response.Body.Close() }() // read-only cleanup cannot affect the result.
	if response.StatusCode != http.StatusOK {
		return nil, fmt.Errorf("list OpenRouter models: HTTP %d", response.StatusCode)
	}
	var list struct {
		Data []struct {
			ID            string `json:"id"`
			ContextLength int    `json:"context_length"`
			Architecture  struct {
				Input []string `json:"input_modalities"`
			} `json:"architecture"`
		} `json:"data"`
	}
	if err := json.NewDecoder(io.LimitReader(response.Body, 32<<20)).Decode(&list); err != nil {
		return nil, fmt.Errorf("decode OpenRouter models: %w", err)
	}
	models := make([]ModelInfo, 0, len(list.Data))
	for _, m := range list.Data {
		models = append(models, ModelInfo{
			ID:            m.ID,
			ContextTokens: m.ContextLength,
			Vision:        slices.Contains(m.Architecture.Input, "image"),
		})
	}
	return models, nil
}
