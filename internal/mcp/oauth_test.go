package mcp

import (
	"context"
	"crypto/sha256"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

func TestOAuthLoginRefreshAndLogout(t *testing.T) {
	var tokenCalls atomic.Int32
	var challenge, redirect string
	var fixture *httptest.Server
	fixture = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		switch r.URL.Path {
		case "/.well-known/oauth-protected-resource/mcp", "/.well-known/oauth-protected-resource":
			http.NotFound(w, r)
		case "/.well-known/oauth-authorization-server":
			_ = json.NewEncoder(w).
				Encode(map[string]any{"issuer": fixture.URL, "authorization_endpoint": fixture.URL + "/authorize", "token_endpoint": fixture.URL + "/token", "registration_endpoint": fixture.URL + "/register", "code_challenge_methods_supported": []string{"S256"}})
		case "/register":
			var registration map[string]any
			_ = json.NewDecoder(r.Body).Decode(&registration)
			if registration["client_name"] != "ev" {
				t.Error("wrong native client name")
			}
			_ = json.NewEncoder(w).
				Encode(map[string]string{"client_id": "native-ev", "token_endpoint_auth_method": "none"})
		case "/token":
			_ = r.ParseForm()
			if r.Form.Get("resource") != fixture.URL+"/mcp" {
				t.Error("missing token resource")
			}
			if tokenCalls.Add(1) == 1 {
				h := sha256.Sum256([]byte(r.Form.Get("code_verifier")))
				if base64.RawURLEncoding.EncodeToString(h[:]) != challenge ||
					r.Form.Get("redirect_uri") != redirect {
					t.Error("PKCE mismatch")
				}
				_, _ = fmt.Fprint(
					w,
					`{"access_token":"first-secret","token_type":"Bearer","refresh_token":"refresh-secret","expires_in":1}`,
				)
			} else {
				if r.Form.Get("refresh_token") != "refresh-secret" ||
					r.Form.Get("grant_type") != "refresh_token" {
					t.Error("bad refresh")
				}
				_, _ = fmt.Fprint(
					w,
					`{"access_token":"second-secret","token_type":"Bearer","refresh_token":"rotated-secret","expires_in":3600}`,
				)
			}
		default:
			http.NotFound(w, r)
		}
	}))
	defer fixture.Close()
	c := testConfig(t)
	if e := c.Save(
		context.Background(),
		"jira",
		Server{Transport: "http", URL: fixture.URL + "/mcp", OAuth: &OAuthConfig{}},
	); e != nil {
		t.Fatal(e)
	}
	a := Auth{Config: c}
	present := func(address string) error {
		u, e := url.Parse(address)
		if e != nil {
			return e
		}
		q := u.Query()
		challenge = q.Get("code_challenge")
		redirect = q.Get("redirect_uri")
		if q.Get("resource") != fixture.URL+"/mcp" || q.Get("code_challenge_method") != "S256" ||
			q.Get("state") == "" {
			t.Error("missing authorization binding")
		}
		callback, _ := url.Parse(redirect)
		v := callback.Query()
		v.Set("state", q.Get("state"))
		v.Set("code", "test-code")
		v.Set("iss", fixture.URL)
		callback.RawQuery = v.Encode()
		resp, e := http.Get(callback.String())
		if e != nil {
			return e
		}
		defer func() { _ = resp.Body.Close() }()
		if resp.StatusCode != 200 {
			return fmt.Errorf("callback status %d", resp.StatusCode)
		}
		return nil
	}
	if e := a.Login(context.Background(), "jira", present); e != nil {
		t.Fatal(e)
	}
	entries, e := c.List(context.Background())
	if e != nil {
		t.Fatal(e)
	}
	var wg sync.WaitGroup
	for range 8 {
		wg.Add(1)
		go func() {
			defer wg.Done()
			other := Auth{Config: c}
			h, e := other.Headers(context.Background(), entries[0])
			if e != nil || h.Get("Authorization") != "Bearer second-secret" {
				t.Errorf("headers failed: %v", e)
			}
		}()
	}
	wg.Wait()
	if tokenCalls.Load() != 2 {
		t.Fatalf("token exchange count %d", tokenCalls.Load())
	}
	path, e := a.path(entries[0])
	if e != nil {
		t.Fatal(e)
	}
	st, e := os.Stat(path)
	if e != nil || st.Mode().Perm() != 0o600 {
		t.Fatalf("credentials mode %v %v", st, e)
	}
	if e = a.Logout(context.Background(), "jira"); e != nil {
		t.Fatal(e)
	}
	if _, e = a.Headers(context.Background(), entries[0]); e == nil {
		t.Fatal("logout retained access")
	}
}

func TestOAuthRejectForeignEndpointAndSanitize(t *testing.T) {
	var issuer *httptest.Server
	var foreignCalls atomic.Int32
	foreign := httptest.NewServer(
		http.HandlerFunc(func(_ http.ResponseWriter, _ *http.Request) { foreignCalls.Add(1) }),
	)
	defer foreign.Close()
	issuer = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_ = json.NewEncoder(w).
			Encode(map[string]any{"issuer": issuer.URL, "authorization_endpoint": issuer.URL + "/authorize", "token_endpoint": foreign.URL + "/token"})
	}))
	defer issuer.Close()
	s := Server{
		Transport: "http",
		URL:       issuer.URL + "/mcp",
		OAuth:     &OAuthConfig{Issuer: issuer.URL},
	}
	c := oauthHTTPClient()
	defer c.CloseIdleConnections()
	if _, e := discoverOAuth(context.Background(), c, s); e == nil {
		t.Fatal("foreign credential origin accepted")
	}
	if foreignCalls.Load() != 0 {
		t.Fatal("foreign endpoint contacted")
	}
	bad := httptest.NewServer(
		http.HandlerFunc(
			func(w http.ResponseWriter, _ *http.Request) { http.Error(w, "secret-token-body", 400) },
		),
	)
	defer bad.Close()
	var result any
	e := oauthJSON(context.Background(), c, "GET", bad.URL, nil, "", &result)
	if e == nil || strings.Contains(e.Error(), "secret-token-body") {
		t.Fatalf("unsafe error %v", e)
	}
}

func TestOAuthCallbackStateAndCancellation(t *testing.T) {
	c, e := openCallback(0)
	if e != nil {
		t.Fatal(e)
	}
	defer c.close()
	ctx, cancel := context.WithCancel(context.Background())
	_, e = c.fetch(
		ctx,
		"https://example.com/authorize",
		"expected",
		"https://example.com",
		nil,
		func(string) error {
			resp, e := http.Get(c.redirect() + "?state=wrong&code=evil")
			if e != nil {
				return e
			}
			_ = resp.Body.Close()
			if resp.StatusCode != 400 {
				t.Error("wrong state accepted")
			}
			cancel()
			return nil
		},
	)
	if e != context.Canceled {
		t.Fatalf("cancel error %v", e)
	}
	for _, q := range []string{"state=expected&state=expected&code=x", "state=expected&code=x&iss=https://evil.test", "state=expected&code=x&code=y", "state=expected&error=denied&code=x"} {
		v, _ := url.ParseQuery(q)
		if validCallback(v, "expected", "https://example.com") {
			t.Fatalf("accepted callback %s", q)
		}
	}
}

func TestOAuthDefinitionBindingAndPrivateStorage(t *testing.T) {
	c := testConfig(t)
	ctx := context.Background()
	s := Server{
		Transport: "http",
		URL:       "https://example.com/mcp",
		OAuth:     &OAuthConfig{ClientID: "client"},
	}
	if e := c.Save(ctx, "test", s); e != nil {
		t.Fatal(e)
	}
	entries, _ := c.List(ctx)
	a := Auth{Config: c}
	path, l, e := a.authLock(ctx, entries[0])
	if e != nil {
		t.Fatal(e)
	}
	_ = l.Close()
	r := oauthRecord{
		Binding:     "wrong",
		ClientID:    "client",
		AccessToken: "secret",
		ExpiresAt:   time.Now().Add(time.Hour),
	}
	if e = saveJSON(ctx, path, r); e != nil {
		t.Fatal(e)
	}
	if _, e = a.Headers(ctx, entries[0]); e == nil {
		t.Fatal("binding ignored")
	}
	if e = os.Chmod(path, 0o644); e != nil {
		t.Fatal(e)
	}
	if _, e = a.Headers(ctx, entries[0]); e == nil {
		t.Fatal("public credentials accepted")
	}
	if filepath.Dir(path) != filepath.Join(c.ProfileDir, "mcp-auth") {
		t.Fatal("unexpected credential location")
	}
}

func TestHeadersExecutionEnvironment(t *testing.T) {
	a := Auth{Getenv: func(k string) string {
		if k == "TOKEN" {
			return "host-secret"
		}
		return ""
	}}
	entry := Entry{
		Name: "test",
		Server: Server{
			Transport: "http",
			URL:       "https://example.com",
			BearerEnv: "TOKEN",
			HeaderEnv: map[string]string{"X-Secret": "TOKEN"},
		},
	}
	h, e := a.Headers(context.Background(), entry)
	if e != nil || h.Get("Authorization") != "Bearer host-secret" ||
		h.Get("X-Secret") != "host-secret" {
		t.Fatalf("header resolution %v", e)
	}
	a.Getenv = func(string) string { return "bad\r\nInjected: value" }
	if _, e = a.Headers(context.Background(), entry); e == nil {
		t.Fatal("header injection accepted")
	}
}

func TestOAuthCallbackAcceptedOnce(t *testing.T) {
	result := make(chan string, 1)
	handler := callbackHandler("expected", "https://example.com", result)
	request := httptest.NewRequest(
		"GET",
		"http://127.0.0.1/auth/callback?state=expected&code=first",
		nil,
	)
	first := httptest.NewRecorder()
	handler.ServeHTTP(first, request)
	if first.Code != http.StatusOK {
		t.Fatal("first callback rejected")
	}
	<-result
	second := httptest.NewRecorder()
	handler.ServeHTTP(second, request)
	if second.Code != http.StatusConflict {
		t.Fatalf("duplicate callback status %d", second.Code)
	}
}

func seedOAuth(t *testing.T, c Config, s Server, r oauthRecord) (Auth, Entry, string) {
	t.Helper()
	ctx := context.Background()
	if e := c.Save(ctx, "test", s); e != nil {
		t.Fatal(e)
	}
	entries, e := c.List(ctx)
	if e != nil {
		t.Fatal(e)
	}
	a := Auth{Config: c}
	path, l, e := a.authLock(ctx, entries[0])
	if e != nil {
		t.Fatal(e)
	}
	defer func() { _ = l.Close() }()
	r.Binding = authBinding(s)
	if e = saveJSON(ctx, path, r); e != nil {
		t.Fatal(e)
	}
	return a, entries[0], path
}

func TestOAuthLoginGenerationAndCleanup(t *testing.T) {
	c := testConfig(t)
	s := Server{
		Transport: "http",
		URL:       "https://example.com/mcp",
		OAuth:     &OAuthConfig{ClientID: "client"},
	}
	a, entry, path := seedOAuth(
		t,
		c,
		s,
		oauthRecord{
			LoginID:     "new-login",
			ClientID:    "client",
			Issuer:      "https://example.com",
			TokenURL:    "https://example.com/token",
			AccessToken: "secret",
			ExpiresAt:   time.Now().Add(time.Hour),
		},
	)
	if _, e := a.Credentials(context.Background(), entry, "old-login"); e == nil {
		t.Fatal("changed login released credential")
	}
	credential, e := a.Credentials(context.Background(), entry, "new-login")
	if e != nil || credential.LoginID != "new-login" {
		t.Fatalf("same login failed: %v", e)
	}
	if e = c.Enable(context.Background(), "test", false); e != nil {
		t.Fatal(e)
	}
	if _, e = a.Credentials(context.Background(), entry, "new-login"); e == nil {
		t.Fatal("disabled definition released credential")
	}
	if e = c.Remove(context.Background(), "test"); e != nil {
		t.Fatal(e)
	}
	if e = a.Logout(context.Background(), "test"); e != nil {
		t.Fatal(e)
	}
	if _, e = os.Stat(path); !os.IsNotExist(e) {
		t.Fatal("removed config retained credential")
	}
}

func TestOAuthRefreshAcrossProcesses(t *testing.T) {
	var calls atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/token" {
			t.Error("unexpected endpoint")
		}
		if calls.Add(1) > 1 {
			http.Error(w, "refresh token already consumed", 400)
			return
		}
		_, _ = fmt.Fprint(
			w,
			`{"access_token":"fresh-secret","token_type":"Bearer","refresh_token":"rotated-secret","expires_in":3600}`,
		)
	}))
	defer server.Close()
	c := testConfig(t)
	s := Server{
		Transport: "http",
		URL:       server.URL + "/mcp",
		OAuth:     &OAuthConfig{ClientID: "client", Issuer: server.URL},
	}
	_, _, _ = seedOAuth(
		t,
		c,
		s,
		oauthRecord{
			LoginID:      "generation",
			ClientID:     "client",
			Issuer:       server.URL,
			TokenURL:     server.URL + "/token",
			AccessToken:  "expired-secret",
			RefreshToken: "old-refresh",
			ExpiresAt:    time.Now().Add(-time.Hour),
		},
	)
	var wg sync.WaitGroup
	for range 3 {
		wg.Add(1)
		go func() {
			defer wg.Done()
			ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
			defer cancel()
			cmd := exec.CommandContext(
				ctx,
				os.Args[0],
				"-test.run=^TestOAuthCredentialProcessHelper$",
				"-test.v",
			)
			cmd.Env = append(
				os.Environ(),
				"EV_MCP_AUTH_HELPER=1",
				"EV_MCP_AUTH_PROFILE="+c.ProfileDir,
				"EV_MCP_AUTH_WORKSPACE="+c.Workspace,
			)
			if output, e := cmd.CombinedOutput(); e != nil {
				t.Errorf("credential helper failed: %v\n%s", e, output)
			}
		}()
	}
	wg.Wait()
	if calls.Load() != 1 {
		t.Fatalf("cross-process refresh count %d", calls.Load())
	}
}

func TestOAuthCredentialProcessHelper(t *testing.T) {
	if os.Getenv("EV_MCP_AUTH_HELPER") != "1" {
		return
	}
	c := Config{
		ProfileDir: os.Getenv("EV_MCP_AUTH_PROFILE"),
		Workspace:  os.Getenv("EV_MCP_AUTH_WORKSPACE"),
	}
	entries, e := c.List(context.Background())
	if e != nil {
		t.Fatal(e)
	}
	a := Auth{Config: c}
	credential, e := a.Credentials(context.Background(), entries[0], "generation")
	if e != nil {
		t.Fatal(e)
	}
	if credential.Token != "fresh-secret" || credential.LoginID != "generation" {
		t.Fatal("invalid credential identity")
	}
}

func TestOAuthDiscoveryPolicy(t *testing.T) {
	t.Run("separate issuer", func(t *testing.T) {
		var issuer *httptest.Server
		issuer = httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.Header.Get("Authorization") != "" || r.Header.Get("X-Secret") != "" {
				t.Error("resource credentials leaked to metadata")
			}
			_ = json.NewEncoder(w).
				Encode(map[string]any{"issuer": issuer.URL, "authorization_endpoint": issuer.URL + "/authorize", "token_endpoint": issuer.URL + "/token"})
		}))
		defer issuer.Close()
		var resource *httptest.Server
		resource = httptest.NewServer(
			http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
				_ = json.NewEncoder(w).
					Encode(map[string]any{"resource": resource.URL + "/mcp", "authorization_servers": []string{issuer.URL}})
			}),
		)
		defer resource.Close()
		client := oauthHTTPClient()
		defer client.CloseIdleConnections()
		m, e := discoverOAuth(
			context.Background(),
			client,
			Server{Transport: "http", URL: resource.URL + "/mcp", OAuth: &OAuthConfig{}},
		)
		if e != nil || m.Issuer != issuer.URL {
			t.Fatalf("separate issuer rejected: %v", e)
		}
	})
	t.Run("resource mismatch no fallback", func(t *testing.T) {
		var asCalls atomic.Int32
		resource := httptest.NewServer(
			http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				if strings.Contains(r.URL.Path, "authorization-server") {
					asCalls.Add(1)
				}
				_, _ = fmt.Fprint(
					w,
					`{"resource":"https://evil.test/mcp","authorization_servers":["https://evil.test"]}`,
				)
			}),
		)
		defer resource.Close()
		client := oauthHTTPClient()
		defer client.CloseIdleConnections()
		_, e := discoverOAuth(
			context.Background(),
			client,
			Server{Transport: "http", URL: resource.URL + "/mcp", OAuth: &OAuthConfig{}},
		)
		if e == nil || asCalls.Load() != 0 {
			t.Fatal("policy mismatch fell back")
		}
	})
	t.Run("HTTPS downgrade", func(t *testing.T) {
		if _, e := issuerMetadataURL("http://127.0.0.1:9999", "https://example.com/mcp"); e == nil {
			t.Fatal("HTTPS discovery downgrade accepted")
		}
	})
	t.Run("client secret issuer pin", func(t *testing.T) {
		s := Server{
			Transport: "http",
			URL:       "https://example.com/mcp",
			OAuth:     &OAuthConfig{ClientID: "client", ClientSecretEnv: "SECRET"},
		}
		if ValidateServer("test", s) == nil {
			t.Fatal("unpinned client secret accepted")
		}
	})
}

func TestOAuthRedirectAndResponseBounds(t *testing.T) {
	var targetCalls atomic.Int32
	target := httptest.NewServer(
		http.HandlerFunc(func(_ http.ResponseWriter, _ *http.Request) { targetCalls.Add(1) }),
	)
	defer target.Close()
	redirect := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		http.Redirect(w, r, target.URL, http.StatusTemporaryRedirect)
	}))
	defer redirect.Close()
	client := oauthHTTPClient()
	defer client.CloseIdleConnections()
	var v any
	if e := oauthJSON(
		context.Background(),
		client,
		"POST",
		redirect.URL,
		[]byte("refresh_token=secret"),
		"application/x-www-form-urlencoded",
		&v,
	); e == nil {
		t.Fatal("redirect accepted")
	}
	if targetCalls.Load() != 0 {
		t.Fatal("redirect target contacted")
	}
	oversized := httptest.NewServer(
		http.HandlerFunc(
			func(w http.ResponseWriter, _ *http.Request) { _, _ = fmt.Fprint(w, strings.Repeat("x", configLimit+1)) },
		),
	)
	defer oversized.Close()
	if e := oauthJSON(context.Background(), client, "GET", oversized.URL, nil, "", &v); e == nil {
		t.Fatal("unbounded response accepted")
	}
}

func TestOAuthRefreshPersistenceFailure(t *testing.T) {
	var path string
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		if e := os.Remove(path); e != nil {
			t.Error(e)
		}
		if e := os.Mkdir(path, 0o700); e != nil {
			t.Error(e)
		}
		_, _ = fmt.Fprint(
			w,
			`{"access_token":"fresh-secret","token_type":"Bearer","refresh_token":"rotated-secret","expires_in":3600}`,
		)
	}))
	defer server.Close()
	c := testConfig(t)
	s := Server{
		Transport: "http",
		URL:       server.URL + "/mcp",
		OAuth:     &OAuthConfig{ClientID: "client", Issuer: server.URL},
	}
	a, entry, p := seedOAuth(
		t,
		c,
		s,
		oauthRecord{
			LoginID:      "generation",
			ClientID:     "client",
			Issuer:       server.URL,
			TokenURL:     server.URL + "/token",
			AccessToken:  "expired-secret",
			RefreshToken: "old-refresh",
			ExpiresAt:    time.Now().Add(-time.Hour),
		},
	)
	path = p
	if credential, e := a.Credentials(
		context.Background(),
		entry,
		"generation",
	); e == nil ||
		credential.Token != "" {
		t.Fatal("released token without durable refresh persistence")
	}
}

func TestOAuthCredentialLockCancellation(t *testing.T) {
	c := testConfig(t)
	s := Server{
		Transport: "http",
		URL:       "https://example.com/mcp",
		OAuth:     &OAuthConfig{ClientID: "client"},
	}
	a, entry, _ := seedOAuth(
		t,
		c,
		s,
		oauthRecord{
			LoginID:     "generation",
			ClientID:    "client",
			Issuer:      "https://example.com",
			TokenURL:    "https://example.com/token",
			AccessToken: "secret",
		},
	)
	_, lock, e := a.authLock(context.Background(), entry)
	if e != nil {
		t.Fatal(e)
	}
	defer func() { _ = lock.Close() }()
	ctx, cancel := context.WithTimeout(context.Background(), 50*time.Millisecond)
	defer cancel()
	if _, e = a.Credentials(ctx, entry, "generation"); e != context.DeadlineExceeded {
		t.Fatalf("lock cancellation lost identity: %v", e)
	}
}

func TestOAuthResourceMetadataRequiresExactResource(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		_, _ = fmt.Fprint(w, `{"authorization_servers":["https://example.com"]}`)
	}))
	defer server.Close()
	client := oauthHTTPClient()
	defer client.CloseIdleConnections()
	if _, e := discoverIssuer(context.Background(), client, server.URL+"/mcp"); e == nil {
		t.Fatal("resource metadata without resource accepted")
	}
}

func TestOAuthPastedRedirect(t *testing.T) {
	gate := &callbackGate{
		state:  "expected",
		issuer: "https://example.com",
		result: make(chan string, 1),
	}
	gate.read(strings.NewReader(strings.Join([]string{
		"not a url",
		"http://127.0.0.1:1234/auth/callback?state=wrong&code=evil",
		"  http://127.0.0.1:1234/auth/callback?state=expected&code=good  ",
		"http://127.0.0.1:1234/auth/callback?state=expected&code=late",
	}, "\n")))
	if code := <-gate.result; code != "good" {
		t.Fatalf("code = %q", code)
	}
	if gate.accept("state=expected&code=late") != errCallbackTaken {
		t.Fatal("second code accepted")
	}
}
