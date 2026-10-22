package mcp

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/url"
	"strings"
	"time"
)

func oauthHTTPClient() *http.Client {
	return &http.Client{
		Transport: &http.Transport{
			Proxy:                  nil,
			DisableCompression:     true,
			ResponseHeaderTimeout:  10 * time.Second,
			MaxResponseHeaderBytes: 32 << 10,
		},
		Timeout:       30 * time.Second,
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
	}
}
func closeOAuthClient(c *http.Client) { c.CloseIdleConnections() }
func sameOrigin(a, b string) bool {
	u, e := url.Parse(a)
	v, f := url.Parse(b)
	return e == nil && f == nil && strings.EqualFold(u.Scheme, v.Scheme) &&
		strings.EqualFold(u.Host, v.Host)
}

func oauthURL(address, issuer string) error {
	if e := validateHTTPServer(address); e != nil {
		return e
	}
	if issuer != "" && !sameOrigin(address, issuer) {
		return errors.New("OAuth endpoint origin does not match issuer")
	}
	return nil
}

var errOAuthNotFound = errors.New("OAuth metadata endpoint not found")

func oauthJSON(
	ctx context.Context,
	c *http.Client,
	method, address string,
	body []byte,
	content string,
	out any,
) error {
	req, e := http.NewRequestWithContext(ctx, method, address, bytes.NewReader(body))
	if e != nil {
		return errors.New("invalid OAuth request")
	}
	req.Header.Set("Accept", "application/json")
	if content != "" {
		req.Header.Set("Content-Type", content)
	}
	resp, e := c.Do(req)
	if e != nil {
		if ctx.Err() != nil {
			return ctx.Err()
		}
		return errors.New("OAuth network request failed")
	}
	defer func() { _ = resp.Body.Close() }()
	err := decodeOAuthResponse(resp, out)
	if err != nil && ctx.Err() != nil {
		return ctx.Err()
	}
	return err
}

func decodeOAuthResponse(resp *http.Response, out any) error {
	data, e := io.ReadAll(io.LimitReader(resp.Body, configLimit+1))
	if e != nil || len(data) > configLimit {
		return errors.New("OAuth response unavailable or exceeds limit")
	}
	if resp.StatusCode == http.StatusNotFound {
		return errOAuthNotFound
	}
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return errors.New("OAuth endpoint rejected request")
	}
	if e = json.Unmarshal(data, out); e != nil {
		return errors.New("invalid OAuth endpoint response")
	}
	return nil
}

type oauthMetadata struct {
	Issuer                        string   `json:"issuer"`
	AuthorizationEndpoint         string   `json:"authorization_endpoint"`
	TokenEndpoint                 string   `json:"token_endpoint"`
	RegistrationEndpoint          string   `json:"registration_endpoint"`
	ScopesSupported               []string `json:"scopes_supported"`
	CodeChallengeMethodsSupported []string `json:"code_challenge_methods_supported"`
}

func discoverOAuth(ctx context.Context, c *http.Client, s Server) (oauthMetadata, error) {
	issuer := s.OAuth.Issuer
	if issuer == "" {
		var e error
		issuer, e = discoverIssuer(ctx, c, s.URL)
		if e != nil {
			return oauthMetadata{}, e
		}
	}
	address, e := issuerMetadataURL(issuer, s.URL)
	if e != nil {
		return oauthMetadata{}, e
	}
	var m oauthMetadata
	if e := oauthJSON(ctx, c, "GET", address, nil, "", &m); e != nil {
		return m, e
	}
	return m, validateOAuthMetadata(m, issuer)
}

func issuerMetadataURL(issuer, resource string) (string, error) {
	if e := oauthURL(issuer, ""); e != nil {
		return "", e
	}
	if strings.HasPrefix(resource, "https:") && !strings.HasPrefix(issuer, "https:") {
		return "", errors.New("HTTPS MCP resource cannot use HTTP OAuth issuer")
	}
	u, _ := url.Parse(issuer)
	if u.RawQuery != "" {
		return "", errors.New("OAuth issuer must not contain query")
	}
	path := strings.TrimRight(u.Path, "/")
	u.Path = "/.well-known/oauth-authorization-server" + path
	u.RawQuery = ""
	u.Fragment = ""
	return u.String(), nil
}

func validateOAuthMetadata(m oauthMetadata, issuer string) error {
	if m.Issuer != issuer {
		return errors.New("OAuth metadata issuer mismatch")
	}
	for _, endpoint := range []struct{ address, kind string }{{m.AuthorizationEndpoint, "authorization"}, {m.TokenEndpoint, "token"}} {
		address := endpoint.address
		if address == "" {
			return errors.New("OAuth metadata endpoint missing")
		}
		if e := oauthEndpointURL(address, issuer, endpoint.kind); e != nil {
			return e
		}
	}
	if m.RegistrationEndpoint != "" {
		if e := oauthURL(m.RegistrationEndpoint, issuer); e != nil {
			return e
		}
	}
	return validatePKCE(m.CodeChallengeMethodsSupported)
}

func validatePKCE(methods []string) error {
	if len(methods) > 0 {
		found := false
		for _, v := range methods {
			found = found || v == "S256"
		}
		if !found {
			return errors.New("OAuth server does not support PKCE S256")
		}
	}
	return nil
}

func discoverIssuer(ctx context.Context, c *http.Client, resource string) (string, error) {
	// protected-resource metadata must stay on the configured resource origin.
	u, _ := url.Parse(resource)
	path := strings.TrimRight(u.Path, "/")
	u.Path = "/.well-known/oauth-protected-resource" + path
	u.RawQuery = ""
	var m struct {
		Resource             string   `json:"resource"`
		AuthorizationServers []string `json:"authorization_servers"`
	}
	e := oauthJSON(ctx, c, "GET", u.String(), nil, "", &m)
	if errors.Is(e, errOAuthNotFound) {
		u.Path = "/.well-known/oauth-protected-resource"
		e = oauthJSON(ctx, c, "GET", u.String(), nil, "", &m)
	}
	if errors.Is(e, errOAuthNotFound) {
		// older MCP servers (including Atlassian) publish only origin AS metadata.
		return u.Scheme + "://" + u.Host, nil
	}
	if e != nil {
		return "", e
	}
	if m.Resource != resource &&
		(resource != "https://mcp.slack.com/mcp" || m.Resource != "https://mcp.slack.com") {
		return "", errors.New("OAuth resource metadata mismatch")
	}
	if len(m.AuthorizationServers) != 1 {
		return "", errors.New("OAuth requires one authorization server or explicit issuer")
	}
	return m.AuthorizationServers[0], nil
}

// oauthEndpointURL limits Slack's cross-origin exception to each endpoint's role.
func oauthEndpointURL(address, issuer, kind string) error {
	if issuer == "https://mcp.slack.com" {
		if kind == "authorization" && address == "https://slack.com/oauth/v2_user/authorize" ||
			kind == "token" && address == "https://slack.com/api/oauth.v2.user.access" {
			return nil
		}
	}
	return oauthURL(address, issuer)
}
