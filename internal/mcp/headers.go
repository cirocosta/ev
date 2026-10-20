package mcp

import (
	"context"
	"errors"
	"net/http"
	"strings"
)

func validateHeaders(s Server) error {
	if s.Transport == "stdio" && len(s.Headers)+len(s.HeaderEnv) > 0 {
		return errors.New("stdio cannot use HTTP headers")
	}
	if len(s.Headers)+len(s.HeaderEnv) > 64 {
		return errors.New("MCP exceeds 64 headers")
	}
	seen := map[string]bool{}
	if e := validateLiteralHeaders(s, seen); e != nil {
		return e
	}
	for n, v := range s.HeaderEnv {
		if e := admitHeader(s, seen, n, true); e != nil {
			return e
		}
		if !validVariable(v) {
			return errors.New("invalid MCP header variable")
		}
	}
	return nil
}

func validateLiteralHeaders(s Server, seen map[string]bool) error {
	for n, v := range s.Headers {
		if e := admitHeader(s, seen, n, false); e != nil {
			return e
		}
		if !validHeaderValue(v) {
			return errors.New("invalid MCP header value")
		}
	}
	return nil
}

func admitHeader(s Server, seen map[string]bool, n string, env bool) error {
	key := http.CanonicalHeaderKey(n)
	if !validHeaderName(n) || len(n) > 128 || seen[key] {
		return errors.New("invalid or duplicate MCP header")
	}
	seen[key] = true
	switch key {
	case "Host",
		"Accept",
		"Content-Type",
		"Content-Length",
		"Connection",
		"Transfer-Encoding",
		"Upgrade",
		"Trailer",
		"Te",
		"Mcp-Session-Id",
		"Mcp-Protocol-Version",
		"Last-Event-Id",
		"Proxy-Authorization",
		"Proxy-Authenticate":
		return errors.New("MCP header reserved for protocol")
	case "Authorization":
		if !env || s.BearerEnv != "" || s.OAuth != nil {
			return errors.New("authorization requires exclusive header_env")
		}
	}
	return nil
}

func validHeaderName(n string) bool {
	if n == "" {
		return false
	}
	for _, r := range n {
		if r >= 'a' && r <= 'z' || r >= 'A' && r <= 'Z' || r >= '0' && r <= '9' {
			continue
		}
		if !strings.ContainsRune("!#$%&'*+-.^_`|~", r) {
			return false
		}
	}
	return true
}

func validHeaderValue(v string) bool {
	if len(v) > 64<<10 {
		return false
	}
	for i := range len(v) {
		if v[i] < 32 && v[i] != '\t' || v[i] == 127 {
			return false
		}
	}
	return true
}

// Headers resolves execution-host credentials without initiating sign-in.
// An established OAuth connection must instead use Credentials with its LoginID.
func (a *Auth) Headers(ctx context.Context, entry Entry) (http.Header, error) {
	if e := ValidateServer(entry.Name, entry.Server); e != nil {
		return nil, e
	}
	h, e := a.environmentHeaders(entry.Server)
	if e != nil {
		return nil, e
	}
	if entry.Server.OAuth != nil {
		token, e := a.Credentials(ctx, entry, "")
		if e != nil {
			return nil, e
		}
		h.Set("Authorization", "Bearer "+token.Token)
	}
	if e := boundHeaders(h); e != nil {
		return nil, e
	}
	return h, nil
}

func (a *Auth) environmentHeaders(s Server) (http.Header, error) {
	h := make(http.Header)
	for n, v := range s.Headers {
		h.Set(n, v)
	}
	for n, k := range s.HeaderEnv {
		v := a.getenv(k)
		if v == "" || !validHeaderValue(v) {
			return nil, errors.New("MCP header environment missing or invalid")
		}
		h.Set(n, v)
	}
	if s.BearerEnv != "" {
		v := a.getenv(s.BearerEnv)
		if v == "" || !validHeaderValue(v) {
			return nil, errors.New("MCP bearer environment missing or invalid")
		}
		h.Set("Authorization", "Bearer "+v)
	}
	return h, nil
}

func boundHeaders(h http.Header) error {
	total := 0
	for k, vs := range h {
		for _, v := range vs {
			total += len(k) + len(v)
		}
	}
	if total > 64<<10 {
		return errors.New("MCP headers exceed 64 KiB")
	}
	return nil
}
