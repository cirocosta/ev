// Package api defines ev HTTP request and response values.
package api

// MCPOAuthConfig selects explicit ev-owned PKCE sign-in and optional issuer/client pins.
type MCPOAuthConfig struct {
	ClientID        string   `json:"client_id,omitempty"`
	ClientSecretEnv string   `json:"client_secret_env,omitempty"`
	Issuer          string   `json:"issuer,omitempty"`
	Scopes          []string `json:"scopes,omitempty"`
	RedirectURI     string   `json:"redirect_uri,omitempty"`
	CallbackPort    int      `json:"callback_port,omitempty"`
}
