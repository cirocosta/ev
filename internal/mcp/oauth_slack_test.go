package mcp

import (
	"context"
	"encoding/json"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

type slackMetadataTransport struct{}

func (slackMetadataTransport) RoundTrip(r *http.Request) (*http.Response, error) {
	body := `{"resource":"https://mcp.slack.com","authorization_servers":["https://mcp.slack.com"]}`
	status := 200
	if strings.HasSuffix(r.URL.Path, "/mcp") {
		status = 404
		body = `{}`
	}
	return &http.Response{
		StatusCode: status,
		Body:       io.NopCloser(strings.NewReader(body)),
		Header:     make(http.Header),
	}, nil
}

func TestSlackOAuthCompatibility(t *testing.T) {
	t.Run("resource alias", func(t *testing.T) {
		c := &http.Client{Transport: slackMetadataTransport{}}
		issuer, e := discoverIssuer(context.Background(), c, "https://mcp.slack.com/mcp")
		if e != nil || issuer != "https://mcp.slack.com" {
			t.Fatalf("issuer %q: %v", issuer, e)
		}
		for _, resource := range []string{"https://mcp.slack.com/other", "https://mcp.slack.com/mcp?x=1", "https://other.test/mcp"} {
			if _, e := discoverIssuer(context.Background(), c, resource); e == nil {
				t.Fatalf("accepted resource %s", resource)
			}
		}
	})
	t.Run("metadata and saved token", func(t *testing.T) {
		m := oauthMetadata{
			Issuer:                "https://mcp.slack.com",
			AuthorizationEndpoint: "https://slack.com/oauth/v2_user/authorize",
			TokenEndpoint:         "https://slack.com/api/oauth.v2.user.access",
		}
		if e := validateOAuthMetadata(m, m.Issuer); e != nil {
			t.Fatal(e)
		}
		s := Server{URL: "https://mcp.slack.com/mcp", OAuth: &OAuthConfig{}}
		r := oauthRecord{Issuer: m.Issuer, TokenURL: m.TokenEndpoint}
		if e := validateSavedEndpoints(s, r); e != nil {
			t.Fatal(e)
		}
		for _, bad := range []string{"https://slack.com/api/other", "https://slack.com/api/oauth.v2.user.access?x=1", "https://slack.com.evil.test/api/oauth.v2.user.access", m.AuthorizationEndpoint} {
			r.TokenURL = bad
			if e := validateSavedEndpoints(s, r); e == nil {
				t.Fatalf("accepted token %s", bad)
			}
		}
		m.RegistrationEndpoint = m.TokenEndpoint
		if e := validateOAuthMetadata(m, m.Issuer); e == nil {
			t.Fatal("accepted foreign registration")
		}
	})
	t.Run("registered redirect config", func(t *testing.T) {
		var o OAuthConfig
		if e := json.Unmarshal(
			[]byte(
				`{"client_id":"1601185624273.8899143856786","redirect_uri":"http://localhost:3118/callback"}`,
			),
			&o,
		); e != nil {
			t.Fatal(e)
		}
		b, _ := json.Marshal(o)
		if !strings.Contains(string(b), `"redirect_uri":"http://localhost:3118/callback"`) {
			t.Fatalf("redirect lost: %s", b)
		}
	})
}

func TestSlackOAuthRejectMetadataEndpoints(t *testing.T) {
	const issuer = "https://mcp.slack.com"
	valid := oauthMetadata{
		Issuer:                issuer,
		AuthorizationEndpoint: "https://slack.com/oauth/v2_user/authorize",
		TokenEndpoint:         "https://slack.com/api/oauth.v2.user.access",
	}
	for _, tc := range []struct{ name, issuer, authorization, token string }{
		{"wrong advertised issuer", "https://other.test", valid.AuthorizationEndpoint, valid.TokenEndpoint},
		{"authorization trailing slash", issuer, valid.AuthorizationEndpoint + "/", valid.TokenEndpoint},
		{"token trailing slash", issuer, valid.AuthorizationEndpoint, valid.TokenEndpoint + "/"},
		{"authorization wrong role", issuer, valid.TokenEndpoint, valid.TokenEndpoint},
		{"token wrong role", issuer, valid.AuthorizationEndpoint, valid.AuthorizationEndpoint},
	} {
		t.Run(tc.name, func(t *testing.T) {
			m := oauthMetadata{
				Issuer:                tc.issuer,
				AuthorizationEndpoint: tc.authorization,
				TokenEndpoint:         tc.token,
			}
			if e := validateOAuthMetadata(m, issuer); e == nil {
				t.Fatal("accepted invalid Slack metadata")
			}
		})
	}
	t.Run("wrong expected issuer", func(t *testing.T) {
		if e := validateOAuthMetadata(valid, "https://other.test"); e == nil {
			t.Fatal("accepted wrong expected issuer")
		}
	})
}

func TestSlackOAuthRejectSavedRefreshEndpoints(t *testing.T) {
	var calls atomic.Int32
	foreign := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		calls.Add(1)
		http.Error(w, "unexpected refresh", http.StatusBadRequest)
	}))
	defer foreign.Close()
	for _, tc := range []struct{ name, issuer, token string }{
		{"wrong role", "https://mcp.slack.com", "https://slack.com/oauth/v2_user/authorize"},
		{"foreign", "https://mcp.slack.com", foreign.URL + "/token"},
		{"trailing slash", "https://mcp.slack.com", "https://slack.com/api/oauth.v2.user.access/"},
		{"wrong issuer", "https://other.test", "https://slack.com/api/oauth.v2.user.access"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			s := Server{
				Transport: "http",
				URL:       "https://mcp.slack.com/mcp",
				OAuth:     &OAuthConfig{ClientID: "client", Issuer: "https://mcp.slack.com"},
			}
			r := oauthRecord{
				LoginID:      "generation",
				ClientID:     "client",
				Issuer:       tc.issuer,
				TokenURL:     tc.token,
				AccessToken:  "expired-secret",
				RefreshToken: "refresh-secret",
				ExpiresAt:    time.Now().Add(-time.Hour),
			}
			want := validateSavedEndpoints(s, r)
			if want == nil {
				t.Fatal("invalid test endpoint accepted")
			}
			a, entry, _ := seedOAuth(t, testConfig(t), s, r)
			ctx, cancel := context.WithTimeout(context.Background(), time.Second)
			defer cancel()
			credential, e := a.Credentials(ctx, entry, "generation")
			if e == nil || e.Error() != want.Error() || credential.Token != "" {
				t.Fatalf(
					"expected endpoint rejection %q without credential, got %q: %v",
					want,
					credential.Token,
					e,
				)
			}
			if n := calls.Load(); n != 0 {
				t.Fatalf("invalid saved endpoint caused %d HTTP requests", n)
			}
		})
	}
}

func TestOAuthRedirectAuthority(t *testing.T) {
	for _, address := range []string{
		"http://::1:3118/callback",
		"http://[127.0.0.1]:3118/callback",
		"http://[localhost]:3118/callback",
	} {
		t.Run(address, func(t *testing.T) {
			if e := validateRedirectURI(
				&OAuthConfig{ClientID: "client", RedirectURI: address},
			); e == nil {
				t.Fatal("accepted malformed redirect authority")
			}
		})
	}
	for _, address := range []string{
		"http://[::1]:3118/callback",
		"http://127.0.0.1:3118/callback",
		"http://localhost:3118/callback",
	} {
		t.Run(address, func(t *testing.T) {
			if e := validateRedirectURI(
				&OAuthConfig{ClientID: "client", RedirectURI: address},
			); e != nil {
				t.Fatalf("rejected valid redirect authority: %v", e)
			}
		})
	}
}

func TestOAuthConfiguredRedirect(t *testing.T) {
	for _, address := range []string{"https://localhost:3118/callback", "http://evil.test:3118/callback", "http://127.0.0.2:3118/callback", "http://localhost/callback", "http://localhost:0/callback", "http://localhost:3118/callback?x=1", "http://user@localhost:3118/callback", "http://localhost:3118/callback#x"} {
		if e := validateRedirectURI(
			&OAuthConfig{ClientID: "client", RedirectURI: address},
		); e == nil {
			t.Errorf("accepted %s", address)
		}
	}
	for _, o := range []*OAuthConfig{{RedirectURI: "http://localhost:3118/callback"}, {ClientID: "client", RedirectURI: "http://localhost:3118/callback", CallbackPort: 3118}} {
		if e := validateRedirectURI(o); e == nil {
			t.Error("accepted conflicting config")
		}
	}
	l, e := net.Listen("tcp", "127.0.0.1:0")
	if e != nil {
		t.Fatal(e)
	}
	address := "http://localhost:" + strings.Split(l.Addr().String(), ":")[1] + "/callback"
	_ = l.Close()
	c, e := openConfiguredCallback(&OAuthConfig{ClientID: "client", RedirectURI: address})
	if e != nil {
		t.Fatal(e)
	}
	defer c.close()
	if c.redirect() != address {
		t.Fatalf("redirect changed: %s", c.redirect())
	}
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	code, e := c.fetch(ctx, "unused", "state", "issuer", nil, func(string) error {
		resp, e := http.Get(
			c.redirect() + "?state=state&code=code",
		)
		if e != nil {
			return e
		}
		defer func() { _ = resp.Body.Close() }()
		if resp.StatusCode != 200 {
			t.Errorf("callback status %d", resp.StatusCode)
		}
		return nil
	})
	if e != nil || code != "code" {
		t.Fatalf("code %q: %v", code, e)
	}
	gate := &callbackGate{path: "/callback", state: "state", result: make(chan string, 1)}
	w := httptest.NewRecorder()
	gate.ServeHTTP(w, httptest.NewRequest("GET", "/auth/callback?state=state&code=code", nil))
	if w.Code != 400 {
		t.Fatalf("wrong path status %d", w.Code)
	}
}
