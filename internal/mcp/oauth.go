package mcp

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/cirocosta/ev/internal/fsutil"
)

// Auth owns private credentials. Only explicit Login starts sign-in.
type Auth struct {
	Config Config
	Getenv func(string) string
	// Paste, when set, lets Login take the redirected address typed in a
	// terminal instead of the browser reaching the loopback callback.
	Paste io.Reader
}

// OAuthCredential is transport-only. LoginID changes on sign-in, not refresh.
type OAuthCredential struct{ Token, LoginID string }

type oauthRecord struct {
	LoginID      string    `json:"login_id"`
	Binding      string    `json:"binding"`
	ClientID     string    `json:"client_id"`
	Issuer       string    `json:"issuer"`
	TokenURL     string    `json:"token_url"`
	AccessToken  string    `json:"access_token"`
	RefreshToken string    `json:"refresh_token,omitempty"`
	ExpiresAt    time.Time `json:"expires_at"`
}
type oauthToken struct {
	AccessToken  string `json:"access_token"`
	TokenType    string `json:"token_type"`
	RefreshToken string `json:"refresh_token"`
	ExpiresIn    int64  `json:"expires_in"`
}

func (a *Auth) getenv(k string) string {
	if a.Getenv != nil {
		return a.Getenv(k)
	}
	return ""
}

func authBinding(s Server) string {
	b, _ := json.Marshal(struct {
		URL   string
		OAuth *OAuthConfig
	}{s.URL, s.OAuth})
	h := sha256.Sum256(b)
	return hex.EncodeToString(h[:])
}

func (a *Auth) entry(ctx context.Context, name string, authorized bool) (Entry, error) {
	entries, e := a.Config.Usable(ctx)
	if e != nil {
		return Entry{}, e
	}
	for _, v := range entries {
		if v.Name == name && v.Server.OAuth != nil {
			if authorized && (v.Disabled || v.Trust != "approved") {
				break
			}
			return v, nil
		}
	}
	return Entry{}, errors.New("MCP OAuth server missing, disabled or unapproved")
}

func (a *Auth) path(entry Entry) (string, error) {
	if a.Config.ProfileDir == "" {
		return "", errProfileUnavailable
	}
	prefix := "profile"
	if entry.Source == "project" {
		cwd, e := a.Config.canonical()
		if e != nil {
			return "", e
		}
		h := sha256.Sum256([]byte(cwd))
		prefix = hex.EncodeToString(h[:16])
	}
	if len(entry.Name) > 32 || !safeName.MatchString(entry.Name) {
		return "", errors.New("invalid MCP name")
	}
	return filepath.Join(a.Config.ProfileDir, "mcp-auth", prefix+"-"+entry.Name+".json"), nil
}

func (a *Auth) authLock(ctx context.Context, entry Entry) (string, *os.File, error) {
	path, e := a.path(entry)
	if e != nil {
		return "", nil, e
	}
	if e = os.MkdirAll(filepath.Dir(path), 0o700); e != nil {
		return "", nil, e
	}
	l, e := fsutil.Lock(ctx, path+".lock")
	return path, l, e
}

func (a *Auth) revalidate(ctx context.Context, entry Entry) error {
	now, e := a.entry(ctx, entry.Name, true)
	if e != nil {
		return e
	}
	if now.Source != entry.Source || now.Fingerprint != entry.Fingerprint {
		return errors.New("MCP server changed; reselect before using credentials")
	}
	return nil
}

// Login performs bounded loopback PKCE authorization and stores only ev credentials.
func (a *Auth) Login(ctx context.Context, name string, present func(string) error) error {
	if a.Config.ProfileDir == "" {
		return errProfileUnavailable
	}
	if present == nil {
		return errors.New("OAuth requires URL presenter")
	}
	ctx, cancel := context.WithTimeout(ctx, 5*time.Minute)
	defer cancel()
	entry, e := a.entry(ctx, name, true)
	if e != nil {
		return e
	}
	client := oauthHTTPClient()
	defer closeOAuthClient(client)
	metadata, e := discoverOAuth(ctx, client, entry.Server)
	if e != nil {
		return e
	}
	callback, e := openConfiguredCallback(entry.Server.OAuth)
	if e != nil {
		return errors.New("cannot open OAuth loopback callback")
	}
	defer callback.close()
	record, e := a.register(ctx, client, entry.Server, metadata, callback.redirect())
	if e != nil {
		return e
	}
	verifier := randomURL()
	state := randomURL()
	address := authorizationURL(
		entry.Server,
		metadata,
		callback.redirect(),
		record.ClientID,
		state,
		verifier,
	)
	code, e := callback.fetch(ctx, address, state, metadata.Issuer, a.Paste, present)
	if e != nil {
		return e
	}
	values := url.Values{
		"grant_type":    {"authorization_code"},
		"code":          {code},
		"redirect_uri":  {callback.redirect()},
		"code_verifier": {verifier},
		"resource":      {entry.Server.URL},
		"client_id":     {record.ClientID},
	}
	if e = a.exchange(ctx, client, entry.Server, &record, values); e != nil {
		return e
	}
	path, l, e := a.authLock(ctx, entry)
	if e != nil {
		return e
	}
	defer func() { _ = l.Close() }()
	if e = a.revalidate(ctx, entry); e != nil {
		return e
	}
	return saveJSON(ctx, path, record)
}

func randomURL() string {
	b := make([]byte, 32)
	_, e := rand.Read(b)
	if e != nil {
		panic("system random unavailable")
	}
	return base64.RawURLEncoding.EncodeToString(b)
}

func (a *Auth) register(
	ctx context.Context,
	c *http.Client,
	s Server,
	m oauthMetadata,
	redirect string,
) (oauthRecord, error) {
	r := oauthRecord{
		LoginID:  randomURL(),
		Binding:  authBinding(s),
		Issuer:   m.Issuer,
		TokenURL: m.TokenEndpoint,
		ClientID: s.OAuth.ClientID,
	}
	if r.ClientID != "" {
		return r, nil
	}
	if m.RegistrationEndpoint == "" {
		return r, errors.New(
			"OAuth requires configured client_id; server has no registration endpoint",
		)
	}
	b, _ := json.Marshal(
		map[string]any{
			"client_name":                "ev",
			"redirect_uris":              []string{redirect},
			"grant_types":                []string{"authorization_code", "refresh_token"},
			"response_types":             []string{"code"},
			"token_endpoint_auth_method": "none",
		},
	)
	var result struct {
		ClientID     string `json:"client_id"`
		ClientSecret string `json:"client_secret"`
		AuthMethod   string `json:"token_endpoint_auth_method"`
	}
	if e := oauthJSON(
		ctx,
		c,
		"POST",
		m.RegistrationEndpoint,
		b,
		"application/json",
		&result,
	); e != nil {
		return r, e
	}
	if result.ClientID == "" || result.ClientSecret != "" ||
		result.AuthMethod != "" && result.AuthMethod != "none" {
		return r, errors.New("OAuth registration requires public client authentication")
	}
	r.ClientID = result.ClientID
	return r, nil
}

func (a *Auth) exchange(
	ctx context.Context,
	c *http.Client,
	s Server,
	r *oauthRecord,
	v url.Values,
) error {
	if e := oauthEndpointURL(r.TokenURL, r.Issuer, "token"); e != nil {
		return e
	}
	secret := a.getenv(s.OAuth.ClientSecretEnv)
	if s.OAuth.ClientSecretEnv != "" {
		if secret == "" {
			return errors.New("OAuth client secret environment missing")
		}
		v.Set("client_secret", secret)
	}
	var t oauthToken
	if e := oauthJSON(
		ctx,
		c,
		http.MethodPost,
		r.TokenURL,
		[]byte(v.Encode()),
		"application/x-www-form-urlencoded",
		&t,
	); e != nil {
		return e
	}
	if !strings.EqualFold(t.TokenType, "bearer") || t.AccessToken == "" ||
		!validHeaderValue(t.AccessToken) ||
		t.ExpiresIn < 0 ||
		t.ExpiresIn > 31536000 {
		return errors.New("OAuth token response invalid")
	}
	r.AccessToken = t.AccessToken
	if t.RefreshToken != "" {
		r.RefreshToken = t.RefreshToken
	}
	r.ExpiresAt = time.Time{}
	if t.ExpiresIn > 0 {
		r.ExpiresAt = time.Now().Add(time.Duration(t.ExpiresIn) * time.Second)
	}
	return nil
}

// Credentials checks the reviewed definition and expected login before releasing a token.
func (a *Auth) Credentials(
	ctx context.Context,
	entry Entry,
	expectedLogin string,
) (OAuthCredential, error) {
	ctx, cancel := context.WithTimeout(ctx, 30*time.Second)
	defer cancel()
	path, l, e := a.authLock(ctx, entry)
	if e != nil {
		return OAuthCredential{}, e
	}
	defer func() { _ = l.Close() }()
	if e = a.revalidate(ctx, entry); e != nil {
		return OAuthCredential{}, e
	}
	r, e := readOAuthRecord(path, entry, expectedLogin)
	if e != nil {
		return OAuthCredential{}, e
	}
	if !r.ExpiresAt.IsZero() && time.Until(r.ExpiresAt) < time.Minute {
		if e = a.refresh(ctx, entry, &r, path); e != nil {
			return OAuthCredential{}, e
		}
	}

	return OAuthCredential{Token: r.AccessToken, LoginID: r.LoginID}, nil
}

// Logout removes both profile and canonical-project records, even after removal or disable.
func (a *Auth) Logout(ctx context.Context, name string) error {
	if len(name) > 32 || !safeName.MatchString(name) {
		return errors.New("invalid MCP name")
	}
	for _, source := range []string{"profile", "project"} {
		if e := a.removeCredentials(ctx, Entry{Name: name, Source: source}); e != nil {
			return e
		}
	}
	return nil
}

func (a *Auth) removeCredentials(ctx context.Context, entry Entry) error {
	path, l, e := a.authLock(ctx, entry)
	if e != nil {
		return e
	}
	defer func() { _ = l.Close() }()
	e = os.Remove(path)
	if errors.Is(e, os.ErrNotExist) {
		return nil
	}
	return e
}

func authorizationURL(
	s Server,
	m oauthMetadata,
	redirect, clientID, state, verifier string,
) string {
	hash := sha256.Sum256([]byte(verifier))
	address, _ := url.Parse(m.AuthorizationEndpoint)
	q := address.Query()
	q.Set("response_type", "code")
	q.Set("client_id", clientID)
	q.Set("redirect_uri", redirect)
	q.Set("state", state)
	q.Set("code_challenge", base64.RawURLEncoding.EncodeToString(hash[:]))
	q.Set("code_challenge_method", "S256")
	q.Set("resource", s.URL)
	scopes := s.OAuth.Scopes
	if scopes == nil {
		scopes = m.ScopesSupported
	}
	if len(scopes) > 0 {
		q.Set("scope", strings.Join(scopes, " "))
	}
	address.RawQuery = q.Encode()
	return address.String()
}

func readOAuthRecord(path string, entry Entry, expectedLogin string) (oauthRecord, error) {
	var r oauthRecord
	b, e := readBounded(path, true)
	if e != nil {
		return oauthRecord{}, errors.New(
			"MCP OAuth credentials missing; run ev mcp auth for this server",
		)
	}
	if e = Decode(b, &r); e != nil {
		return oauthRecord{}, errors.New("invalid saved MCP OAuth credentials; sign in again")
	}
	if r.LoginID == "" || r.Binding != authBinding(entry.Server) || r.ClientID == "" ||
		r.AccessToken == "" ||
		!validHeaderValue(r.AccessToken) {
		return oauthRecord{}, errors.New("MCP OAuth definition changed; sign in again")
	}
	if expectedLogin != "" && expectedLogin != r.LoginID {
		return oauthRecord{}, errors.New("MCP OAuth login changed; reselect before calling")
	}
	if e = validateSavedEndpoints(entry.Server, r); e != nil {
		return oauthRecord{}, e
	}
	return r, nil
}

func (a *Auth) refresh(ctx context.Context, entry Entry, r *oauthRecord, path string) error {
	if r.RefreshToken == "" {
		return errors.New("MCP OAuth access expired; sign in again")
	}
	c := oauthHTTPClient()
	defer closeOAuthClient(c)
	v := url.Values{
		"grant_type":    {"refresh_token"},
		"refresh_token": {r.RefreshToken},
		"client_id":     {r.ClientID},
		"resource":      {entry.Server.URL},
	}
	if e := a.exchange(ctx, c, entry.Server, r, v); e != nil {
		return e
	}
	// the provider may have rotated the refresh token: keep the new one
	// even when the turn ends now, or the next use must sign in again.
	if e := saveJSON(context.WithoutCancel(ctx), path, r); e != nil {
		return e
	}
	return a.revalidate(ctx, entry)
}

func validateSavedEndpoints(s Server, r oauthRecord) error {
	if r.Issuer == "" || r.TokenURL == "" {
		return errors.New("saved OAuth endpoint missing; sign in again")
	}
	if s.OAuth.Issuer != "" && s.OAuth.Issuer != r.Issuer {
		return errors.New("saved OAuth issuer mismatch; sign in again")
	}
	if _, e := issuerMetadataURL(r.Issuer, s.URL); e != nil {
		return e
	}
	return oauthEndpointURL(r.TokenURL, r.Issuer, "token")
}
