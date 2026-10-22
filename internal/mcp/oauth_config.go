package mcp

import (
	"errors"
	"net/url"
	"strconv"
	"strings"
)

// OAuthConfig selects explicit ev-owned PKCE sign-in and optional issuer/client pins.
type OAuthConfig struct {
	ClientID        string   `json:"client_id,omitempty"`
	ClientSecretEnv string   `json:"client_secret_env,omitempty"`
	Issuer          string   `json:"issuer,omitempty"`
	Scopes          []string `json:"scopes,omitempty"`
	RedirectURI     string   `json:"redirect_uri,omitempty"`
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
	if e := validateRedirectURI(o); e != nil {
		return e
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

func validateRedirectURI(o *OAuthConfig) error {
	if o.RedirectURI == "" {
		return nil
	}
	u, e := url.Parse(o.RedirectURI)
	if e != nil {
		return errors.New("invalid OAuth redirect_uri")
	}
	port, e := strconv.Atoi(u.Port())
	loopback := u.Hostname() == "localhost" || u.Hostname() == "127.0.0.1" || u.Hostname() == "::1"
	validPort := e == nil && port >= 1 && port <= 65535
	plainURL := u.User == nil && u.RawQuery == "" && !u.ForceQuery && u.Fragment == ""
	if u.Scheme != "http" || !plainURL || u.Path == "" || u.RawPath != "" || !validPort ||
		!loopback {
		return errors.New("OAuth redirect_uri requires HTTP loopback with explicit port and path")
	}
	if o.ClientID == "" || o.CallbackPort != 0 {
		return errors.New("OAuth redirect_uri requires client_id and no callback_port")
	}
	return nil
}
