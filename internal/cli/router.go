package cli

import "github.com/cirocosta/ev/internal/llm"

// routerAPI is the AI Model Router.
func routerAPI() chatAPI {
	return chatAPI{
		name:    llm.RouterName,
		model:   llm.RouterDefaultModel,
		base:    llm.RouterURL,
		baseEnv: "EV_ROUTER_URL",
		auth:    llm.RouterAuth,
		known:   routerCatalog(),
	}
}

// routerCatalog mirrors gx's known identifiers and capabilities, without startup I/O.
func routerCatalog() []chatModel {
	var out []chatModel
	add := func(id string, window int, vision bool) { out = append(out, chatModel{id, window, &vision}) }
	for _, id := range []string{"claude-opus-5-5", "claude-sonnet-5-5", "claude-sonnet-5", "claude-haiku-5-5", "gpt-6.1-sol", "deepseek-ai/DeepSeek-V4.1-Flash", llm.RouterDefaultModel} {
		add(id, 1000000, true)
	}
	add("claude-haiku-4-5", 200000, true)
	for _, id := range []string{"gpt-5.6-luna", "gpt-6-luna", "gpt-6-sol"} {
		add(id, 1050000, true)
	}
	for _, id := range []string{"deepseek-ai/DeepSeek-V4-Pro-0813", "deepseek-ai/DeepSeek-V4-Flash-0731", "zai-org/GLM-5.3"} {
		add(id, 1000000, false)
	}
	add("moonshotai/Kimi-K3", 1048576, true)
	return out
}
