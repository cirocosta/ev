package llm

// Router provider defaults.
const (
	RouterName         = "ai-model-router"
	RouterDefaultModel = "zai-org/GLM-5.3-Flash"
	// RouterURL is the canonical router API prefix.
	RouterURL = "https://ai-model-router-api.eu.foundations.prod.int.hellofresh.io/v1"
)

// RouterAuth is where the router key lives.
var RouterAuth = ChatAuth{Label: "router", File: "router-auth.json", Env: "AI_MODEL_ROUTER_KEY"}
