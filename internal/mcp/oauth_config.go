package mcp

import (
	"errors"
	"strings"
)

// OAuthConfig selects explicit ev-owned PKCE sign-in and optional issuer/client pins.
type OAuthConfig struct {
	ClientID        string   `json:"client_id,omitempty"`
	ClientSecretEnv string   `json:"client_secret_env,omitempty"`
	Issuer          string   `json:"issuer,omitempty"`
	Scopes          []string `json:"scopes,omitempty"`
	CallbackPort    int      `json:"callback_port,omitempty"`
}

func validateOAuth(s Server) error {
	o := s.OAuth
	if o == nil {
		return nil
	}
	if s.Transport != "http" || s.BearerEnv != "" {
		return errors.New("OAuth requires HTTP without bearer_env")
	}
	if o.CallbackPort < 0 || o.CallbackPort > 65535 {
		return errors.New("invalid OAuth callback port")
	}
	if e := validateOAuthClient(o); e != nil {
		return e
	}
	return validateScopes(o.Scopes)
}

func validateScopes(scopes []string) error {
	if len(scopes) > 64 {
		return errors.New("too many OAuth scopes")
	}
	for _, scope := range scopes {
		if scope == "" || len(scope) > 256 || strings.ContainsAny(scope, " \r\n\x00") {
			return errors.New("invalid OAuth scope")
		}
	}
	return nil
}

func validateOAuthClient(o *OAuthConfig) error {
	if len(o.ClientID) > 8192 {
		return errors.New("OAuth client ID exceeds limit")
	}
	if o.ClientSecretEnv != "" &&
		(!validVariable(o.ClientSecretEnv) || o.ClientID == "" || o.Issuer == "") {
		return errors.New(
			"OAuth client secret requires client ID, pinned issuer and valid variable",
		)
	}
	if o.Issuer != "" {
		_, e := issuerMetadataURL(o.Issuer, o.Issuer)
		return e
	}
	return nil
}
